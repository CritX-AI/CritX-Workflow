.. _CFE:

cFE service rows
================

.. row:: CSV row 1
   :id: ROW_001
   :summary: "ES: Housekeeping Message"
   :source_id: "cES1000"
   :description: "Upon receipt of a Message, the cFE shall generate a housekeeping message that includes the following Executive Services items:\n\n- Number of Registered Applications\n- Number of Registered Child Tasks\n- Number of Registered Shared Libraries\n- Reset Type\n- Reset Subtype\n- Number of entries in System Log\n- Size of the System Log\n- Number of bytes used in the System Log\n- Current Exception and Reset Log Index\n- Number of Processor Resets\n- Maximum Number of Processor Resets before a Power On Reset\n- Boot Source\n- ES Valid Command Counter\n- ES Invalid Command Counter"
   :rationale: "Generate housekeeping message for system awareness and management."

.. row:: CSV row 2
   :id: ROW_002
   :summary: "ES: NOOP Event"
   :source_id: "cES1001"
   :description: "Upon receipt of a Command, the cFE shall generate a NO-OP event message."
   :rationale: "This command is useful as a general sub-system aliveness test."

.. row:: CSV row 3
   :id: ROW_003
   :summary: "ES: Valid Command Counter"
   :source_id: "cES1002"
   :description: "Upon receipt of a valid Command, the cFE shall increment a valid Command counter."
   :rationale: "The ground needs the capability to verify that the command was received and accepted by the cFE.  Details of valid commands are documented in the cFE Application Developer's Guide and the cFE User's Guide."

.. row:: CSV row 4
   :id: ROW_004
   :summary: "ES: Invalid Command Counter"
   :source_id: "cES1003"
   :description: "Upon receipt of an invalid Command, the cFE shall increment the invalid Command counter and generate an event message."
   :rationale: "The ground needs an indicator if a command is rejected by the cFE. Details of what makes a command invalid are documented in the cFE Application Developer's Guide and the cFE User's Guide."

.. row:: CSV row 5
   :id: ROW_005
   :summary: "ES: Zero Command Counters"
   :source_id: "cES1004"
   :description: "Upon receipt of a Command, the cFE shall set to zero the valid Command counter and invalid Command counter."
   :rationale: "This command is a common feature in heritage sub-system software design. In general, command counter (valid and invalid) are reset."

.. row:: CSV row 6
   :id: ROW_006
   :summary: "ES: Start Application"
   :source_id: "cES1005"
   :description: "Upon receipt of a Command, the cFE shall create the Command specified Application by defining the Application in the System Resources Definition using information from the Command specified file and beginning execution of the Application."
   :rationale: "A basic feature of the cFE is to be able to dynamically (while the cFE is running) start applications. This requirement allows for an application to be created and started from one of the cFE file systems."

.. row:: CSV row 7
   :id: ROW_007
   :summary: "ES: Start Application - Command Contents"
   :source_id: "cES1005.1"
   :description: "The Command shall include the following parameters:\n\n- Application Path/Filename\n- Application Entry Point\n- Application Name\n- Application Priority\n- Application Stack Size\n- Exception Action (restart application or perform processor reset)"
   :rationale: ""

.. row:: CSV row 8
   :id: ROW_008
   :summary: "ES: Start Application - Location"
   :source_id: "cES1005.2"
   :description: "The Command specified cFE Application file shall be in any valid cFE file system including the volatile file system and the non-volatile file system."
   :rationale: "The command itself does not care about where the cFE Application comes from, it is specified in the path."

.. row:: CSV row 9
   :id: ROW_009
   :summary: "ES: Start Application - Reject Undefined"
   :source_id: "cES1005.3"
   :description: "If the Command specified Application is undefined then the cFE shall reject the Command, increment the invalid command counter and generate an event message."
   :rationale: "Can't start an undefined application."

.. row:: CSV row 10
   :id: ROW_010
   :summary: "ES: Start Application - Reject Already Running"
   :source_id: "cES1005.4"
   :description: "If the Command specified Application is already defined and executing, then the cFE shall reject the Command, increment the invalid Command counter and generate an event message."
   :rationale: "Can't start an application that is already running."

.. row:: CSV row 11
   :id: ROW_011
   :summary: "ES: Delete Application"
   :source_id: "cES1006"
   :description: "Upon receipt of a Command, the cFE shall delete the Command specified Application including all child tasks."
   :rationale: "Need to be able to stop the execution of an Application and remove its System Resources.  The delete will clean-up the application's main task and all of its child tasks.  Note: other cFE components are required to have cleanup routines that ES calls."

.. row:: CSV row 12
   :id: ROW_012
   :summary: "ES: Delete Application - Reject Undefined"
   :source_id: "cES1006.1"
   :description: "If the specified Application is undefined then the cFE shall reject the Command, increment the invalid command counter and generate an event message."
   :rationale: "Can't delete an undefined application."

.. row:: CSV row 13
   :id: ROW_013
   :summary: "ES: Restart Application"
   :source_id: "cES1007"
   :description: "Upon receipt of a Command, the cFE shall Restart the Command specified Application."
   :rationale: "Need to be able to restart an Application. A restart involves deleting it (cleaning up) and then starting it again. This is similar to starting the cFE Application from a file system. When an Application is restarted, the only command parameter required is the application name. All other parameters including the filename are the same as the original cFE Application Create command. The restart is intended for error recovery such as an exception and should not be used to start a new version of an Application. If a Critical Data Store Area is allocated for the Application, it is preserved, and the Application may re-connect to the Critical Data Store Area when it is running again."

.. row:: CSV row 14
   :id: ROW_014
   :summary: "ES: Restart Application - Reject Undefined"
   :source_id: "cES1007.1"
   :description: "If the Command specified Application is undefined then the cFE shall reject the Command, increment the invalid Command counter and generate an event message."
   :rationale: "Can't restart an undefined application."

.. row:: CSV row 15
   :id: ROW_015
   :summary: "ES: Restart Application - Reject On Missing File"
   :source_id: "cES1007.2"
   :description: "If the original cFE Application file is not found then the cFE shall reject the Command, increment the invalid Command counter, and generate an event message."
   :rationale: "Can't restart the Application if the original file has been removed.  The command is aborted during the attempt to load, after the application has been deleted."

.. row:: CSV row 16
   :id: ROW_016
   :summary: "ES: Restart Application - Delete On Non-Parameter Error"
   :source_id: "cES1007.3"
   :description: "If the cFE Application Restart fails due to a non-parameter error, then the cFE shall delete the Application and generate an event message."
   :rationale: "If the Application is already stopped and there is an error restarting it, then the cFE application will be deleted.  Note non-parameter errors do not increment the command error counter, since they are detected after the request has been successfully processed."

.. row:: CSV row 17
   :id: ROW_017
   :summary: "ES: Reload Application"
   :source_id: "cES1008"
   :description: "Upon receipt of a Command the cFE shall Reload the Command specified cFE Application from the Command specified cFE Application file."
   :rationale: "This command enables the ground to replace an Application with only one command. This is required for applications such as a Command Uplink Application, which must be replaced with one command. The specified cFE Application file may be from any valid cFE."

.. row:: CSV row 18
   :id: ROW_018
   :summary: "ES: Reload Application - Reject Undefined"
   :source_id: "cES1008.1"
   :description: "If the specified Application is undefined then the cFE shall reject the Command, increment the invalid Command counter and generate an event message."
   :rationale: "Can't reload an undefined Application."

.. row:: CSV row 19
   :id: ROW_019
   :summary: "ES: Reload Application - Reject On Missing File"
   :source_id: "cES1008.2"
   :description: "If the specified cFE Application file does not exist then the cFE shall reject the command, increment the invalid Command counter, and generate an event message."
   :rationale: "Can't reload the Application if the new file does not exist."

.. row:: CSV row 20
   :id: ROW_020
   :summary: "ES: Reload Application - Delete On Non-Parameter Error"
   :source_id: "cES1008.3"
   :description: "If the cFE Application Reload fails due to a non-parameter error, then the cFE shall delete the Application and generate an event message."
   :rationale: "If the Application is already stopped and there is an error restarting it, then the cFE application will be deleted.    Note non-parameter errors do not increment the command error counter, since they are detected after the request has been successfully processed."

.. row:: CSV row 21
   :id: ROW_021
   :summary: "ES: Power On Reset"
   :source_id: "cES1009"
   :description: "Upon receipt of a Command, the cFE shall perform a Power On Reset of the Core Flight Executive."
   :rationale: "On a flight processor or other embedded processor this command results in rebooting the processor board through the Boot Software. On a desktop system this command will result in the restarting of the cFE, but not the operating system. Note: If the cFE implementation includes more than one cFE core images, it is the responsibility of the Boot Software to select which cFE image is booted."

.. row:: CSV row 22
   :id: ROW_022
   :summary: "ES: Processor Reset"
   :source_id: "cES1010"
   :description: "Upon receipt of a Command, the cFE shall perform a Processor Reset of the Core Flight Executive."
   :rationale: "Need to be able to restart the cFE in the event that there is a problem with the Real Time OS or cFE Core software. Note that restarting the cFE will result in a restart of all of the cFE applications."

.. row:: CSV row 23
   :id: ROW_023
   :summary: "ES: Application Status Message"
   :source_id: "cES1011"
   :description: "Upon receipt of a Command, the cFE shall generate a message that contains a summary of the Command specified Application's properties and state as defined in the Systems Resources Definition including:\n\n- cFE Application Name\n- cFE Application Filename\n- cFE Application Entry Point\n- cFE Application Priority\n- cFE Application Stack Size\n- cFE Application Memory Start Address\n- cFE Application Memory Size\n- cFE Application Child Task Count"
   :rationale: "In order to support remote Application management then the Application's properties and current state need to be externally observable.  Because the ground interface is with Applications rather than Tasks, Task information should be included as well."

.. row:: CSV row 24
   :id: ROW_024
   :summary: "ES: Application Status Record To File"
   :source_id: "cES1012"
   :description: "Upon receipt of a Command, the cFE shall generate a Command specified file that contains all properties and states of all cFE Applications that are defined in the Systems Resources Definition."
   :rationale: "May want information about all applications and tasks defined in the Systems Resources Definition in order to diagnose a problem."

.. row:: CSV row 25
   :id: ROW_025
   :summary: "ES: Application Status Record To File - Default Filename"
   :source_id: "cES1012.1"
   :description: "If a file is not specified, the cFE shall use the `<PLATFORM_DEFINED>` filename."
   :rationale: "Want to specify a default if the user does not want to specify a new filename."

.. row:: CSV row 26
   :id: ROW_026
   :summary: "ES: System Log"
   :source_id: "cES1014"
   :description: "The cFE shall maintain an Executive Services System Log which contains a series of ASCII text strings describing significant events or errors."
   :rationale: "Examples of ES System Log information includes: \"Created new cFE Application:  StoredCommand.app\" or \"Could Not Create OS Queue\" or \"File not found error: /eebank1/StoredCommand.app\" This requirement states that the cFE needs to maintain this information.  There is a separate requirement for the creation of a file to transfer the information to the ground. Note that the information can also be obtained with a raw memory read."

.. row:: CSV row 27
   :id: ROW_027
   :summary: "ES: System Log - Timestamps"
   :source_id: "cES1014.1"
   :description: "Each entry in the Executive Services System Log shall be time tagged with the time that the event happened."
   :rationale: "Need to be able to determine when the event occurred."

.. row:: CSV row 28
   :id: ROW_028
   :summary: "ES: System Log - Calculate Usage"
   :source_id: "cES1014.2"
   :description: "The cFE shall calculate the number of bytes used and number of entries in Executive Services System Log."
   :rationale: "Ground operations need indication of how full the System Log is so that they can clear it, if necessary, in order to make room for new entries (or at least write it to a file to preserve it)."

.. row:: CSV row 29
   :id: ROW_029
   :summary: "ES: System Log - Overwrite On Full"
   :source_id: "cES1014.2.1"
   :description: "If the Executive Services System Log is full and the System Log Mode is set to OVERWRITE then the cFE shall write all new entries from the top of the log."
   :rationale: "Want to provide the capability to continuously record all new System Messages."

.. row:: CSV row 30
   :id: ROW_030
   :summary: "ES: System Log - Discard On Full"
   :source_id: "cES1014.2.2"
   :description: "If the Executive Services System Log is full and the System Log Mode is set to DISCARD then the cFE shall discard all new entries."
   :rationale: "Want to provide capability to stop writing to the System Log in order to preserve to Log which may contain important anomalous messages."

.. row:: CSV row 31
   :id: ROW_031
   :summary: "ES: System Log - Clear On Command"
   :source_id: "cES1015"
   :description: "Upon receipt of a Command, the cFE shall clear the Executive Services System Log."
   :rationale: "Want to be able to clear the Executive Services System Log Buffer so that only the new information is saved."

.. row:: CSV row 32
   :id: ROW_032
   :summary: "ES: System Log - Write To File"
   :source_id: "cES1016"
   :description: "Upon receipt of a Command, the cFE shall copy the information contained in the Executive Services System Log into a Command specified file."
   :rationale: "We did not want to count on a file system for storing the ES System errors in the event that there was a problem with the file system or the file system was not mounted yet.  We did want to provide an easy ground interface for getting the data to the ground"

.. row:: CSV row 33
   :id: ROW_033
   :summary: "ES: System Log - Default Filename"
   :source_id: "cES1016.1"
   :description: "If a file is not specified, the cFE shall use the `<PLATFORM_DEFINED>` filename."
   :rationale: "Want to provide a default in the event a user does not want to have to specify one."

.. row:: CSV row 34
   :id: ROW_034
   :summary: "ES: Exception and Reset Log"
   :source_id: "cES1017"
   :description: "The cFE shall maintain an Executive Services Exception and Reset Log which will log critical system data for exceptions and resets including:\n\n- A time stamp\n- Processor Context information\n- Critical system variables\n- ASCII string stating the reason for the reset"
   :rationale: "Want to be able to save state information prior to a restart (processor, power-on, application, task etc) to help with diagnosing problems.  There is a separate requirement for the creation of a file to transfer the information to the ground."

.. row:: CSV row 35
   :id: ROW_035
   :summary: "ES: Exception and Reset Log - Clear On Command"
   :source_id: "cES1018"
   :description: "Upon receipt of a Command, the cFE shall clear the Executive Services Exception and Reset Log."
   :rationale: "Want to be able to clear the Executive Services Exception and Reset Log so that only the new information is saved."

.. row:: CSV row 36
   :id: ROW_036
   :summary: "ES: Exception and Reset Log - Write To File"
   :source_id: "cES1019"
   :description: "Upon receipt of a Command, the cFE shall copy the information contained in the Executive Services Exception and Reset Log Buffer into a Command specified file."
   :rationale: "The cFE Exception and Reset Log contains a large amount of data and is variable in size. It is easier to dump the contents to a file."

.. row:: CSV row 37
   :id: ROW_037
   :summary: "ES: Exception and Reset Log - Default Filename"
   :source_id: "cES1019.1"
   :description: "If a file is not specified, the cFE shall use the `<PLATFORM_DEFINED>` filename."
   :rationale: "Want to provide a default in the event a user does not want to have to specify one."

.. row:: CSV row 38
   :id: ROW_038
   :summary: "ES: Analyzer Log"
   :source_id: "cES1021"
   :description: "The cFE shall maintain an Executive Services Logic Analyzer Capture Log for capturing application specified timestamps and events for off-line performance analysis."
   :rationale: "The Logic Analyzer Capture Log is used along with a performance log API to allow the cFE and cFE Applications to save performance data that can be downloaded."

.. row:: CSV row 39
   :id: ROW_039
   :summary: "ES: Analyzer Log Record Tag"
   :source_id: "cES1022"
   :description: "Upon receipt of a Request, the cFE shall record the specified Logic Analyzer Capture Tag in the Logic Analyzer Capture Log."
   :rationale: "The cFE Core and cFE Applications make specific calls to create log entries in the Logic Analyzer Capture Log."

.. row:: CSV row 40
   :id: ROW_040
   :summary: "ES: Analyzer Log Record Tag - Timestamp"
   :source_id: "cES1022.1"
   :description: "The cFE shall store a timestamp along with the specified Logic Analyzer Capture Tag."
   :rationale: "Each entry is time-stamped."

.. row:: CSV row 41
   :id: ROW_041
   :summary: "ES: Analyzer Log Record Tag - Overwrite On Full"
   :source_id: "cES1022.2"
   :description: "If the Logic Analyzer Capture Log is full, then the cFE shall write all new entries from the top of the log."
   :rationale: ""

.. row:: CSV row 42
   :id: ROW_042
   :summary: "ES: Analyzer Log Write To File"
   :source_id: "cES1023"
   :description: "Upon receipt of a Command, the cFE shall copy the information contained in the Logic Analyzer Capture Log into a Command Specified file."
   :rationale: "Want to be able to capture the log to a file for post processing."

.. row:: CSV row 43
   :id: ROW_043
   :summary: "ES: Analyzer Log Write To File - Default Filename"
   :source_id: "cES1023.1"
   :description: "If a file is not specified, the cFE shall use the `<PLATFORM_DEFINED>` filename."
   :rationale: "Want to have a default filename."

.. row:: CSV row 44
   :id: ROW_044
   :summary: "ES: Processor Resets Counter Reset"
   :source_id: "cES1024"
   :description: "Upon receipt of a Command, the cFE shall set the Processor Resets counter to zero."
   :rationale: "Ground may want to clear this counter so that infrequent Processor Resets don't result in a Power-on Reset."

.. row:: CSV row 45
   :id: ROW_045
   :summary: "ES: Set Maximum Processor Resets"
   :source_id: "cES1025"
   :description: "Upon receipt of a Command, the cFE shall set the Maximum Processor Resets counter to the Command Specified value."
   :rationale: "Based on ST-5 experience, want to be able to increase the maximum number of Processor Resets in order to prevent a Power-on Reset.  ST-5 used these features when they were having the multiple bit errors in their recorder memory. They set both numbers to 4."

.. row:: CSV row 46
   :id: ROW_046
   :summary: "ES: Critical Data Store Write To File"
   :source_id: "cES1026"
   :description: "Upon receipt of a Command, the cFE shall copy the following Critical Data Store information into the Command Specified file:\n\n1. Critical Data Store Name\n2. Size\n3. Memory Handle\n4. Table Flag"
   :rationale: "This provides a registry of the Critical Data Store."

.. row:: CSV row 47
   :id: ROW_047
   :summary: "ES: Critical Data Store Write To File - Default Filename"
   :source_id: "cES1026.1"
   :description: "If a file is not specified, the cFE shall use the `<PLATFORM_DEFINED>` filename."
   :rationale: "Provide a default file name."

.. row:: CSV row 48
   :id: ROW_048
   :summary: "ES: Critical Data Store Delete"
   :source_id: "cES1027"
   :description: "Upon receipt of a Command, the cFE shall delete the Command Specified Critical Data Store."
   :rationale: "As part of an Application clean-up, want to clean-up the allocated resources."

.. row:: CSV row 49
   :id: ROW_049
   :summary: "ES: System Log Mode"
   :source_id: "cES1028"
   :description: "Upon receipt of Command, the cFE shall set the System Log Mode to the Command-specified mode, either overwrite or discard."
   :rationale: "While in Overwrite Mode the oldest logged System message will be overwritten by the new System message when the System Log Full Flag is set to true.  While in Discard Mode the new message will be discarded, preserving the contents of the full log."

.. row:: CSV row 50
   :id: ROW_050
   :summary: "ES: Analyzer Log Start"
   :source_id: "cES1029"
   :description: "Upon receipt of a Command, the cFE shall start collecting Logic Analyzer Capture Log data."
   :rationale: "Provide capability to start collection of performance data by command."

.. row:: CSV row 51
   :id: ROW_051
   :summary: "ES: Analyzer Log Set Filter Mask"
   :source_id: "cES1030"
   :description: "Upon receipt of a Command, the cFE shall set the Analyzer Log filter mask."
   :rationale: "Provide capability to filter collection of performance data by command."

.. row:: CSV row 52
   :id: ROW_052
   :summary: "ES: Analyzer Log Trigger Mask"
   :source_id: "cES1031"
   :description: "Upon receipt of a Command, the cFE shall set the Analyzer Log trigger mask."
   :rationale: "Provide capability to set the trigger mask for collection of performance data by command."

.. row:: CSV row 53
   :id: ROW_053
   :summary: "ES: Task Status Record To File"
   :source_id: "cES1032"
   :description: "Upon receipt of a Command, the cFE shall generate a Command specified file that contains the cFE Task information."
   :rationale: "Provide capability to write all cFE task data to a file for system status and management."

.. row:: CSV row 54
   :id: ROW_054
   :summary: "ES: Task Status Record To File - Default Filename"
   :source_id: "cES1032.1"
   :description: "If a file is not specified, the cFE shall use the `<PLATFORM_DEFINED>` filename."
   :rationale: "Provide a default file name."

.. row:: CSV row 55
   :id: ROW_055
   :summary: "ES: Get Memory Pool Statistics"
   :source_id: "cES1033"
   :description: "Upon receipt of a Command, the cFE shall generate a message that contains the requested memory pool statistics."
   :rationale: "Supports memory pool management."

.. row:: CSV row 56
   :id: ROW_056
   :summary: "ES: Report Last Reset"
   :source_id: "cES1301"
   :description: "Upon receipt of a Request, the cFE shall provide the type of last reset performed by the processor."
   :rationale: "cFE Applications may perform processing that is specific to each reset type."

.. row:: CSV row 57
   :id: ROW_057
   :summary: "ES: Report Last Reset - Types"
   :source_id: "cES1301.1"
   :description: "The reset types include: Power On Reset Processor Reset."
   :rationale: "cFE Applications may perform processing that is specific to each reset type."

.. row:: CSV row 58
   :id: ROW_058
   :summary: "ES: Report Application ID"
   :source_id: "cES1304"
   :description: "Upon receipt of a Request, the cFE shall provide the cFE Application ID of the calling cFE Application."
   :rationale: "A cFE Application needs to determine its own Application ID."

.. row:: CSV row 59
   :id: ROW_059
   :summary: "ES: Get Task Information"
   :source_id: "cES1305"
   :description: "Upon receipt of a Request the cFE shall provide information for the requested task."
   :rationale: "Allows query of task information for reporting or management."

.. row:: CSV row 60
   :id: ROW_060
   :summary: "ES: Report Application ID By Name"
   :source_id: "cES1306"
   :description: "Upon receipt of a Request, the cFE shall provide the cFE Application ID which corresponds to the specified cFE Application Name."
   :rationale: "The Executive Services will assign an Application ID. The Application Name is specified when the cFE Application is created.  This Request will provide a way to determine the cFE Application ID when the pre-determined Application Name is passed in."

.. row:: CSV row 61
   :id: ROW_061
   :summary: "ES: Report Application Name"
   :source_id: "cES1307"
   :description: "Upon receipt of a Request, the cFE shall provide the cFE Application Name which corresponds to the specified cFE Application ID."
   :rationale: "The Executive Services will assign an Application ID. This Request will provide a way to determine an Application's name from its Application ID."

.. row:: CSV row 62
   :id: ROW_062
   :summary: "ES: Delete Application"
   :source_id: "cES1309"
   :description: "Upon receipt of a Request, the cFE shall delete the specified Application including all child tasks."
   :rationale: "Need to be able to stop the execution of an Application and remove its System Resources.  The delete will clean-up the application's main task and all of its child tasks.  Note: other cFE components are required to have cleanup routines that ES calls."

.. row:: CSV row 63
   :id: ROW_063
   :summary: "ES: Delete Application - Reject Undefined"
   :source_id: "cES1309.1"
   :description: "If the specified Application is undefined then the cFE shall record the error in the System Log and return an error code."
   :rationale: "Can't delete an undefined application."

.. row:: CSV row 64
   :id: ROW_064
   :summary: "ES: Restart Application"
   :source_id: "cES1310"
   :description: "Upon receipt of a Request the cFE shall Restart the specified Application."
   :rationale: "Need to be able to restart an Application. A restart involves deleting it (cleaning up) and then starting it again. This is similar to starting the cFE Application from a file system. When an Application is restarted, the only parameter required is the application name. All other parameters including the filename are the same as the original cFE Application Create Request. The restart is intended for error recovery such as an exception and should not be used to start a new version of an Application. If a Critical Data Store Area is allocated for the Application, it is preserved, and the Application may re-connect to the Critical Data Store Area when it is running again."

.. row:: CSV row 65
   :id: ROW_065
   :summary: "ES: Restart Application- Reject Undefined"
   :source_id: "cES1310.1"
   :description: "If the specified Application is undefined then the cFE shall record the error in the System Log and return an error code."
   :rationale: "Can't restart an undefined application."

.. row:: CSV row 66
   :id: ROW_066
   :summary: "ES: Restart Application - Reject On Missing File"
   :source_id: "cES1310.2"
   :description: "If the original cFE Application file is not found, then the cFE shall record the error in the System Log and return an error code."
   :rationale: "Can't restart the Application if the original file has been removed. In this case, the Application will continue without a restart."

.. row:: CSV row 67
   :id: ROW_067
   :summary: "ES: Restart Application - Delete On Non-Parameter Error"
   :source_id: "cES1310.3"
   :description: "If the cFE Application Restart fails due to a non-parameter error, then the cFE shall record the error in the System Log and return an error code."
   :rationale: "If the Application is already stopped and there is an error restarting it, then the cFE application will be deleted."

.. row:: CSV row 68
   :id: ROW_068
   :summary: "ES: Create Child Task"
   :source_id: "cES1311"
   :description: "Upon receipt of a Request, the cFE shall create the specified cFE Child Task within the cFE Application that owns the task and begin execution of the task."
   :rationale: "Each cFE Application's main task has the capability to create and start one or more child tasks."

.. row:: CSV row 69
   :id: ROW_069
   :summary: "ES: Create Child Task - Report Error"
   :source_id: "cES1311.1"
   :description: "In the event that the cFE Child Task cannot be created, the cFE shall record the error in the System Log and return an error code."
   :rationale: "Need to keep track of the Child Task Create Failures."

.. row:: CSV row 70
   :id: ROW_070
   :summary: "ES: Create Child Task - Invalid From Child Task"
   :source_id: "cES1311.2"
   :description: "In the event a child task attempts to create another child task, the cFE shall record the error in the System Log and return an error code."
   :rationale: "Only the cFE Application's main task can create a child task. This prevents confusion with parent/child task relationships and the allocation/deallocation of resources."

.. row:: CSV row 71
   :id: ROW_071
   :summary: "ES: Delete Child Task"
   :source_id: "cES1312"
   :description: "Upon receipt of a Request, the cFE shall delete the specified cFE Child Task within the cFE Application that owns the task."
   :rationale: "As part of a cFE Application cleanup, the Application needs to be able to delete each child task."

.. row:: CSV row 72
   :id: ROW_072
   :summary: "ES: Delete Child Task - Error If Application Main Task"
   :source_id: "cES1312.1"
   :description: "If the specified task is the cFE Application Main Task, the request shall record the error in the System Log and return an error code."
   :rationale: "Cannot use Child Task Exit or Delete on the cFE Application Main Task."

.. row:: CSV row 73
   :id: ROW_073
   :summary: "ES: End Child Task"
   :source_id: "cES1314"
   :description: "Upon receipt of a Request, the cFE shall end execution of the calling cFE Child Task."
   :rationale: " cFE Child Task needs to be able to exit and end execution."

.. row:: CSV row 74
   :id: ROW_074
   :summary: "ES: End Child Task - Reject If Application Main Task"
   :source_id: "cES1314.1"
   :description: "If the calling task is the cFE Application Main Task, the cFE shall record the error in the System Log and reject the request."
   :rationale: "Cannot use Child Task Exit or Delete on the cFE Application Main Task."

.. row:: CSV row 75
   :id: ROW_075
   :summary: "ES: Reserve Critical Data Store"
   :source_id: "cES1315"
   :description: "Upon receipt of a Request, the cFE shall reserve the Request specified amount of memory in the Critical Data Store for the cFE Application using the Request specified name."
   :rationale: "The Critical Data Store will be used by Applications to store critical parameters that will be preserved after an application or processor restart. ES will allocate the memory for the application."

.. row:: CSV row 76
   :id: ROW_076
   :summary: "ES: Reserve Critical Data Store - Size Change"
   :source_id: "cES1315.1"
   :description: "If a Critical Data Store exists for the Request specified name but has a different size than what is specified in the Request, the cFE shall remove the existing Critical Data Store and create a new one using the Request specified name and size."
   :rationale: "Assumes that if the sizes don't match then something has changed and the CDS can't be trusted."

.. row:: CSV row 77
   :id: ROW_077
   :summary: "ES: Reserve Critical Data Store - Invalid Data Integrity"
   :source_id: "cES1315.2"
   :description: "If a Critical Data Store exists for the Request specified name but the Data Integrity value is invalid, the cFE shall remove the existing Critical Data Store and create a new one using the Request specified name and size."
   :rationale: "Assumes that if the CRC is invalid then the CDS can't be trusted."

.. row:: CSV row 78
   :id: ROW_078
   :summary: "ES: Copy From Critical Data Store"
   :source_id: "cES1316"
   :description: "Upon receipt of a Request, the cFE shall copy the contents from the Request specified Critical Data Store to the Request specified address."
   :rationale: "Provides the capability to restore the local data with the contents of the critical data store."

.. row:: CSV row 79
   :id: ROW_079
   :summary: "ES: Copy From Critical Data Store - Invalid Data Integrity"
   :source_id: "cES1316.1"
   :description: "If the Data Integrity Value is invalid, the cFE shall return an error."
   :rationale: "Critical Data Store is verified as part of restoring, with the result indicated in the return code.  Allows the API user to handle the error as appropriate per use."

.. row:: CSV row 80
   :id: ROW_080
   :summary: "ES: Copy From Critical Data Store - Non-Existent"
   :source_id: "cES1316.2"
   :description: "If the Request Specified Critical Data Store does not exist, then the data shall not be copied."
   :rationale: "Can't copy data if the reference is wrong."

.. row:: CSV row 81
   :id: ROW_081
   :summary: "ES: Power On Reset"
   :source_id: "cES1317"
   :description: "Upon receipt of a Request, the cFE shall perform a Power On Reset of the Core Flight Executive."
   :rationale: "Need to be able to reset the cFE in the event that there is a critical problem. The direct call is provided in the case where the normal task message passing is not working. As a result of the Power On Reset, all code and data are re-initialized and the cFE is returned to its default power-on state."

.. row:: CSV row 82
   :id: ROW_082
   :summary: "ES: Processor Reset"
   :source_id: "cES1318"
   :description: "Upon receipt of a Request, the cFE shall perform a Processor Reset of the Core Flight Executive."
   :rationale: "Need to be able to restart the cFE in the event that there is a problem with the cFE core. The direct call is provided in the case where the normal task message passing is not working."

.. row:: CSV row 83
   :id: ROW_083
   :summary: "ES: Exit Application"
   :source_id: "cES1319"
   :description: "Upon receipt of a Request, the cFE shall exit the calling cFE Application and delete the Applications' resources."
   :rationale: "Need to have a cFE program exit. This request can be used for both critical errors and a planned shutdown of a cFE application."

.. row:: CSV row 84
   :id: ROW_084
   :summary: "ES: Prepare Memory Pool"
   :source_id: "cES1320"
   :description: "Upon receipt of a Request, the cFE shall prepare a Memory Pool for run time memory allocation/de-allocation."
   :rationale: "The Memory Allocation interface allows the cFE Application to supply a Pool of memory, which can be used for efficient memory allocation and de-allocation."

.. row:: CSV row 85
   :id: ROW_085
   :summary: "ES: Prepare Memory Pool - Too Small"
   :source_id: "cES1320.1"
   :description: "If the specified size is less than the <PLATFORM_DEFINED> minimum block size, the cFE shall record the error in the System Log and return an error code."
   :rationale: "If the size of the Pool is not valid, then an error must be returned."

.. row:: CSV row 86
   :id: ROW_086
   :summary: "ES: Allocate Memory"
   :source_id: "cES1321"
   :description: "Upon receipt of a Request the cFE shall allocate a block of memory of the specified size from the specified Memory Pool, protected with a semaphore while processing."
   :rationale: "The Memory Allocation interface allows the cFE Application to allocate a block of memory from a previously created memory pool."

.. row:: CSV row 87
   :id: ROW_087
   :summary: "ES: Allocate Memory - Invalid ID"
   :source_id: "cES1321.2"
   :description: "If the specified Memory Pool identifier is invalid, then the cFE shall record the error in the System Log and return an error code."
   :rationale: "If the handle or Memory Pool ID is not valid, then an error must be returned."

.. row:: CSV row 88
   :id: ROW_088
   :summary: "ES: Allocate Memory - Too Large"
   :source_id: "cES1321.3"
   :description: "If the specified size is too large for the specified Memory Pool, the cFE shall record the error in the System Log and return an error code."
   :rationale: "Cannot allocate a memory block bigger than the pool."

.. row:: CSV row 89
   :id: ROW_089
   :summary: "ES: De-allocate Memory"
   :source_id: "cES1322"
   :description: "Upon receipt of a Request the cFE shall de-allocate the specified block of memory from the specified Memory Pool."
   :rationale: "The Memory Allocation interface allows the cFE Application to de-allocate a block of memory from a previously created memory pool."

.. row:: CSV row 90
   :id: ROW_090
   :summary: "ES: De-allocate Memory - Invalid ID"
   :source_id: "cES1322.1"
   :description: "If the specified Memory Pool identifier is invalid, then the cFE shall record the error in the System Log and return an error code."
   :rationale: "Need to have a valid Memory Pool identifier in order to de-allocate a block of memory."

.. row:: CSV row 91
   :id: ROW_091
   :summary: "ES: Calculate Data Integrity Value"
   :source_id: "cES1323"
   :description: "Upon receipt of a Request, the cFE shall calculate a Data Integrity value over the given range of memory using the specified algorithm. The algorithm shall be one of the following:\n\n- XOR: Exclusive OR\n- CRC16: 16 Bit Cyclic Redundancy Check\n- CRC32: 32 Bit Cyclic Redundancy Check"
   :rationale: "We need to provide a checksum/CRC utility."

.. row:: CSV row 92
   :id: ROW_092
   :summary: "ES: Copy To Critical Data Store"
   :source_id: "cES1328"
   :description: "Upon receipt of a Request, the cFE shall copy the data starting at the Request specified address to the Request specified Critical Data Store."
   :rationale: "Applications need to periodically copy the local data into the CDS so that it can be preserved.  Note that the CDS is not required to exist on-card (local address space).  This provides the capability for a mission to use off-card bulk storage."

.. row:: CSV row 93
   :id: ROW_093
   :summary: "ES: Copy To Critical Data Store - Calculate Data Integrity Value"
   :source_id: "cES1328.1"
   :description: "The cFE shall calculate a Data Integrity Value for the Request specified Critical Data Store and store it."
   :rationale: "Every time data is written to the CDS, a CRC must be recalculated in order to have a reference for any CDS validation.  Note that Applications are responsible for determining whether the contents of a CDS Block are still logically valid."

.. row:: CSV row 94
   :id: ROW_094
   :summary: "ES: Copy To Critical Data Store - Invalid Critical Data Store"
   :source_id: "cES1328.2"
   :description: "If the Request Specified Critical Data Store does not exist, then the data shall not be copied."
   :rationale: "Can't copy data if the reference is wrong."

.. row:: CSV row 95
   :id: ROW_095
   :summary: "ES: Allocate Memory No Semaphore"
   :source_id: "cES1329"
   :description: "Upon receipt of a Request the cFE shall allocate a block of memory of the specified size from the specified Memory Pool, without semaphore protection while processing."
   :rationale: "The Memory Allocation interface allows the cFE Application to allocate a block of memory from a previously created memory pool."

.. row:: CSV row 96
   :id: ROW_096
   :summary: "ES: Get Memory Pool Statistics"
   :source_id: "cES1330"
   :description: "Upon receipt of a Request the cFE shall provide the requested memory pool statistics."
   :rationale: "Supports memory pool management."

.. row:: CSV row 97
   :id: ROW_097
   :summary: "ES: Get Memory Buffer Information"
   :source_id: "cES1331"
   :description: "Upon receipt of a Request the cFE shall provide the requested memory buffer information."
   :rationale: "Supports memory buffer management."

.. row:: CSV row 98
   :id: ROW_098
   :summary: "ES: Reload Application"
   :source_id: "cES1332"
   :description: "Upon receipt of a Request the cFE shall reload the requested application."
   :rationale: "Supports application management.  The application is deleted first, and any load failures (missing file, startup error, etc) will result in the application not reloading."

.. row:: CSV row 99
   :id: ROW_099
   :summary: "ES: Run Loop"
   :source_id: "cES1333"
   :description: "Upon receipt of a Request the cFE shall process application execution status requests and increment the execution counter."
   :rationale: "Supports application management, and indication of main application loop aliveness."

.. row:: CSV row 100
   :id: ROW_100
   :summary: "ES: Wait For System State"
   :source_id: "cES1334"
   :description: "Upon receipt of a Request the cFE shall pend the application until the requested state is reached with a timeout."
   :rationale: "Allows an application to wait for a minimum system state, with timeout to avoid hanging up a critical application."

.. row:: CSV row 101
   :id: ROW_101
   :summary: "ES: Wait for Startup Sync"
   :source_id: "cES1335"
   :description: "Upon receipt of a Request the cFE shall pend and application until the system operational state is reached."
   :rationale: "Allows an application to wait for the operational system state, with timeout to avoid hanging up a critical application."

.. row:: CSV row 102
   :id: ROW_102
   :summary: "ES: Get Application Information"
   :source_id: "cES1336"
   :description: "Upon receipt of a Request the cFE shall provide information for the requested application."
   :rationale: "Allows query of application information for reporting or management."

.. row:: CSV row 103
   :id: ROW_103
   :summary: "ES: Increment Task Counter"
   :source_id: "cES1337"
   :description: "Upon receipt of a Request the cFE shall increment the execution counter for the calling application."
   :rationale: "Provides a mechanism to increment the execution counter without run status processing as done in ES Run Loop."

.. row:: CSV row 104
   :id: ROW_104
   :summary: "ES: Register Generic Counter"
   :source_id: "cES1338"
   :description: "Upon receipt of a Request the cFE shall register a generic counter for use."
   :rationale: "Generic counter management."

.. row:: CSV row 105
   :id: ROW_105
   :summary: "ES: Delete Generic Counter"
   :source_id: "cES1339"
   :description: "Upon receipt of a Request the cFE shall delete the requested generic counter."
   :rationale: "Generic counter management."

.. row:: CSV row 106
   :id: ROW_106
   :summary: "ES: Increment Generic Counter"
   :source_id: "cES1340"
   :description: "Upon receipt of a Request the cFE shall increment the requested generic counter."
   :rationale: "Generic counter management."

.. row:: CSV row 107
   :id: ROW_107
   :summary: "ES: Set Generic Counter"
   :source_id: "cES1341"
   :description: "Upon receipt of a Request the cFE shall set the requested counter to the requested value."
   :rationale: "Generic counter management."

.. row:: CSV row 108
   :id: ROW_108
   :summary: "ES: Get Generic Counter"
   :source_id: "cES1342"
   :description: "Upon receipt of a Request the cFE shall provide the counter value for the requested generic counter."
   :rationale: "Generic counter management."

.. row:: CSV row 109
   :id: ROW_109
   :summary: "ES: Get Generic Counter ID By Name"
   :source_id: "cES1343"
   :description: "Upon receipt of a Request the cFE shall provide the generic counter ID for the requested generic counter name."
   :rationale: "Generic counter management."

.. row:: CSV row 110
   :id: ROW_110
   :summary: "ES: Get Library Information"
   :source_id: "cES1344"
   :description: "Upon receipt of a Request the cFE shall provide information for the requested library."
   :rationale: "Allows query of library information for reporting or management."

.. row:: CSV row 111
   :id: ROW_111
   :summary: "ES: Delete Memory Pool"
   :source_id: "cES1345"
   :description: "Upon receipt of a Request, the cFE shall delete a Memory Pool."
   :rationale: "Allows for management of memory resources, delete of pool once no longer needed."

.. row:: CSV row 112
   :id: ROW_112
   :summary: "ES: Get Generic Counter Name"
   :source_id: "cES1346"
   :description: "Upon receipt of a Request the cFE shall provide the generic counter name."
   :rationale: "Generic counter management."

.. row:: CSV row 113
   :id: ROW_113
   :summary: "ES: Power On Reset Identify Sub-Type"
   :source_id: "cES1500"
   :description: "Upon a Power-on Reset, the cFE shall identify the <PLATFORM_DEFINED> Power On reset sub-type."
   :rationale: "Each mission may want to further distinguish between Processor reset types in order to tailor their system's behavior.  For example, a mission may want to take different behavior for a watchdog time out and the execution of the processor's reset instructions."

.. row:: CSV row 114
   :id: ROW_114
   :summary: "ES: Power On Reset Clear System Log"
   :source_id: "cES1501"
   :description: "Upon a Power-On Reset, the cFE shall clear the Executive Services System Log."
   :rationale: "Want to be able to determine what errors are logged by the cFE. This log is not preserved on a Power-On reset."

.. row:: CSV row 115
   :id: ROW_115
   :summary: "ES: Power On Reset Clear Exception and Reset Log"
   :source_id: "cES1502"
   :description: "Upon a Power-On Reset, the cFE shall clear the Executive Services Exception and Reset Log."
   :rationale: "Want to be able to get a snapshot of some critical parameters prior to a reset as well as log the resets that have occurred."

.. row:: CSV row 116
   :id: ROW_116
   :summary: "ES: Power On Reset Clear Volatile File System"
   :source_id: "cES1503"
   :description: "Upon a Power-On Reset, the cFE shall clear the Volatile File system."
   :rationale: "The Volatile File system is initialized during a Power-on Reset."

.. row:: CSV row 117
   :id: ROW_117
   :summary: "ES: Power On Reset Clear Critical Data Store"
   :source_id: "cES1504"
   :description: "Upon a Power-On Reset, the cFE shall clear the contents of the Critical Data Store."
   :rationale: "The purpose of the critical data store is to save data that an Application wants to preserve across a processor restart. This area will be cleared during a Power-On Reset."

.. row:: CSV row 118
   :id: ROW_118
   :summary: "ES: Power On Reset Create OS Objects"
   :source_id: "cES1505"
   :description: "Upon a Power-on Reset, the cFE shall create all operating system objects required by the cFE."
   :rationale: "This is a table-driven startup that includes: Core cFE Applications, semaphores, queues, and shared memory segments. It can also contain calls to initialize device drivers and interrupts."

.. row:: CSV row 119
   :id: ROW_119
   :summary: "ES: Power On Reset Mount Non-Volatile File System"
   :source_id: "cES1506"
   :description: "Upon a Power-on Reset, the cFE shall mount the non-volatile file system."
   :rationale: "Non-volatile file system contains the files for each of the cFE Applications. On a Power-On reset, the external cFE Applications are loaded from the Volatile file system."

.. row:: CSV row 120
   :id: ROW_120
   :summary: "ES: Power On Reset Set Up Volatile File System"
   :source_id: "cES1507"
   :description: "Upon a Power-on Reset, the cFE shall create, format and mount the volatile file system."
   :rationale: "The volatile file system is a key part of the cFE. It is used for logs, data files and new cFE Applications."

.. row:: CSV row 121
   :id: ROW_121
   :summary: "ES: Power On Reset Process Startup File"
   :source_id: "cES1508"
   :description: "Upon a Power-on Reset, the cFE shall process all entries in the cFE Startup File located in the non-volatile file system."
   :rationale: "There is a file that contains all of the Applications, Shared Libraries, and Device Drivers that are to be created and started."

.. row:: CSV row 122
   :id: ROW_122
   :summary: "ES: Power On Reset Process Startup File - Start Apps"
   :source_id: "cES1508.1"
   :description: "The cFE shall create and start cFE Applications according to the entry in the cFE Startup File."
   :rationale: "The cFE supports loading and creating new cFE Applications during system startup."

.. row:: CSV row 123
   :id: ROW_123
   :summary: "ES: Power On Reset Process Startup File - Init Libs"
   :source_id: "cES1508.2"
   :description: "The cFE shall create and initialize cFE Shared Libraries according to the entry in the cFE Startup File."
   :rationale: "The cFE supports creating and initializing cFE Shared Libraries during system startup."

.. row:: CSV row 124
   :id: ROW_124
   :summary: "ES: Power On Reset Exception and Reset Log Entry"
   :source_id: "cES1509"
   :description: "Upon a Power On Reset, the cFE shall make an entry in the Executive Services Exception and Reset Log, recording the Power On Reset."
   :rationale: "One purpose of the Executive Services Exception and Reset Log is to log all resets."

.. row:: CSV row 125
   :id: ROW_125
   :summary: "ES: Processor Reset Identify Sub-Type"
   :source_id: "cES1510"
   :description: "Upon a Processor Reset, the cFE shall identify the <PLATFORM_DEFINED> Processor reset sub-type."
   :rationale: "Each mission may want to further distinguish between Processor reset types in order to tailor their system's behavior.  For example, a mission may want to take different behavior for a watchdog time out and the execution of the processor's reset instructions."

.. row:: CSV row 126
   :id: ROW_126
   :summary: "ES: Processor Reset Preserve System Log"
   :source_id: "cES1511"
   :description: "Upon a Processor Reset, the cFE shall preserve the Executive Services System Log."
   :rationale: "Want to be able to determine what errors are logged by the cFE. This log is not preserved on a Power-On reset."

.. row:: CSV row 127
   :id: ROW_127
   :summary: "ES: Processor Reset Preserve Exception and Reset Log"
   :source_id: "cES1512"
   :description: "Upon a Processor Reset, the cFE shall preserve the Executive Services Exception and Reset Log."
   :rationale: "ES needs to retain this information to support diagnosing cause of processor reset as well as preserving information that is required to count the number of resets."

.. row:: CSV row 128
   :id: ROW_128
   :summary: "ES: Processor Reset Preserve Volatile File System"
   :source_id: "cES1513"
   :description: "Upon a Processor Reset, the cFE shall preserve the Volatile File system."
   :rationale: "During a processor reset, the Volatile File System and its contents will be preserved."

.. row:: CSV row 129
   :id: ROW_129
   :summary: "ES: Processor Reset Preserve Critical Data Store"
   :source_id: "cES1514"
   :description: "Upon a Processor Reset, the cFE shall preserve the contents of the Critical Data Store."
   :rationale: "The purpose of the critical data store is to save data that an Application wants to preserve across a processor restart."

.. row:: CSV row 130
   :id: ROW_130
   :summary: "ES: Processor Reset Create OS Objects"
   :source_id: "cES1515"
   :description: "Upon a Processor Reset, the cFE shall create all operating system objects required by the cFE."
   :rationale: "Items such as tasks, semaphores, queues, and shared memory segments would be initialized."

.. row:: CSV row 131
   :id: ROW_131
   :summary: "ES: Processor Reset Create OS Objects - Platform Response On Failure"
   :source_id: "cES1515.1"
   :description: "If the creation of the operating system object fails, the cFE shall perform a `<PLATFORM_DEFINED>` response."
   :rationale: "The response to operating system object creation failure depends on the platform configuration and is abstracted at the platform layer."

.. row:: CSV row 132
   :id: ROW_132
   :summary: "ES: Processor Reset Mount Non-Volatile File System"
   :source_id: "cES1516"
   :description: "Upon a Processor Reset, the cFE shall mount the non-volatile file system."
   :rationale: "Non-volatile file system contains the files for each of the cFE Applications. On a Power-On reset, the external cFE Applications can be loaded from the Volatile file system."

.. row:: CSV row 133
   :id: ROW_133
   :summary: "ES: Processor Reset Set Up Volatile File System"
   :source_id: "cES1517"
   :description: "Upon a Processor Reset, the cFE shall check and mount the volatile file system."
   :rationale: "Want to preserve the Volatile file system across a processor reset."

.. row:: CSV row 134
   :id: ROW_134
   :summary: "ES: Processor Reset Set Up Volatile File System - Format On Failure"
   :source_id: "cES1517.1"
   :description: "If the volatile file system check fails, the cFE shall format the volatile file system and create a system log entry."
   :rationale: "If the volatile file system is corrupt, it must be reformatted to allow the cFE to function."

.. row:: CSV row 135
   :id: ROW_135
   :summary: "ES: Processor Reset Process Volatile Startup File"
   :source_id: "cES1518"
   :description: "Upon a Processor Reset, the cFE shall process all entries in the cFE Startup File located in the volatile file system."
   :rationale: "There is a file that contains all of the cFE Applications and Shared Libraries that are to be loaded and started. The cFE will check to see if this file is in the volatile file system. This file facilitates restarting a processor using patches that were made."

.. row:: CSV row 136
   :id: ROW_136
   :summary: "ES: Processor Reset Process Volatile Startup File - Start Apps"
   :source_id: "cES1518.1"
   :description: "The cFE shall create and start cFE Applications according to the entry in the cFE Startup File."
   :rationale: "The cFE supports loading and creating new cFE Applications during system startup."

.. row:: CSV row 137
   :id: ROW_137
   :summary: "ES: Processor Reset Process Volatile Startup File - Init Libs"
   :source_id: "cES1518.2"
   :description: "The cFE shall create and initialize Shared Libraries according to the entry in the cFE Startup File."
   :rationale: "The cFE supports loading and initializing cFE Shared Libraries during system startup."

.. row:: CSV row 138
   :id: ROW_138
   :summary: "ES: Processor Reset Process Non-Volatile Startup File"
   :source_id: "cES1519"
   :description: "If the system startup file is not present in the volatile file system, the cFE shall process all entries in the cFE Startup File located in the non-volatile file system."
   :rationale: "Need to have a default system startup file which is used if there is no system startup file in volatile memory."

.. row:: CSV row 139
   :id: ROW_139
   :summary: "ES: Processor Reset Process Non-Volatile Startup File - Start Apps"
   :source_id: "cES1519.1"
   :description: "The cFE shall create and start cFE Applications according to the entry in the cFE Startup File."
   :rationale: "The cFE supports loading and creating new cFE Applications during system startup."

.. row:: CSV row 140
   :id: ROW_140
   :summary: "ES: Processor Reset Process Non-Volatile Startup File - Init Libs"
   :source_id: "cES1519.2"
   :description: "The cFE shall create and initialize Shared Libraries according to the entry in the cFE Startup File."
   :rationale: "The cFE supports loading and initializing cFE Shared Libraries during system startup."

.. row:: CSV row 141
   :id: ROW_141
   :summary: "ES: Processor Reset Exception and Reset Log Entry"
   :source_id: "cES1520"
   :description: "Upon a Processor Reset, the cFE shall make an entry in the Executive Services Exception and Reset Log recording the Processor Reset."
   :rationale: "The purpose of the Executive Services Exception and Reset Log is to log all resets and all exceptions that occur."

.. row:: CSV row 142
   :id: ROW_142
   :summary: "ES: Processor Reset Preservation List"
   :source_id: "cES1521"
   :description: "Upon a Processor Reset, the cFE shall preserve the following:\n\n- Boot Source\n- Reset Type\n- Reset Subtype\n- Reset Reason\n- Number of Processor Resets\n- Maximum Processor Resets"
   :rationale: "The purpose of the Executive Services Exception and Reset Log is to log all resets and all exceptions that occur."

.. row:: CSV row 143
   :id: ROW_143
   :summary: "ES: Processor Reset Set System Log Mode"
   :source_id: "cES1522"
   :description: "Upon a Processor Reset, the cFE shall set the System Log Mode to `<PLATFORM_DEFINED>` default mode."
   :rationale: "Typically want to preserve the System Events that may have captured the cause of the processor reset, but system can be configured as desired."

.. row:: CSV row 144
   :id: ROW_144
   :summary: "ES: Power On Reset Set System Log Mode"
   :source_id: "cES1523"
   :description: "Upon a Power-On Reset, the cFE shall set the System Log Mode to `<PLATFORM_DEFINED>` default mode."
   :rationale: "Typically want to overwrite the System Events during normal operations to store the most recent events, but system can be configured as desired."

.. row:: CSV row 145
   :id: ROW_145
   :summary: "FS: Read File Header"
   :source_id: "cES1600"
   :description: "Upon receipt of a Request the cFE shall provide the file header contents of the requested file."
   :rationale: "File management support."

.. row:: CSV row 146
   :id: ROW_146
   :summary: "FS: Initialize File Header"
   :source_id: "cES1601"
   :description: "Upon receipt of a Request the cFE shall initialize the header of the requested file."
   :rationale: "File management support."

.. row:: CSV row 147
   :id: ROW_147
   :summary: "FS: Write File Header"
   :source_id: "cES1602"
   :description: "Upon receipt of a Request the cFE shall write the requested header information to the requested file."
   :rationale: "File management support."

.. row:: CSV row 148
   :id: ROW_148
   :summary: "FS: Set File Timestamp"
   :source_id: "cES1603"
   :description: "Upon receipt of a Request the cFE shall set the requested timestamp on the requested file."
   :rationale: "File management support."

.. row:: CSV row 149
   :id: ROW_149
   :summary: "FS: Extract Filename From Path"
   :source_id: "cES1604"
   :description: "Upon receipt of a Request the cFE shall provide the file name portion of the requested full path."
   :rationale: "File management support."

.. row:: CSV row 150
   :id: ROW_150
   :summary: "FS: Filename Auto-Complete"
   :source_id: "cES1605"
   :description: "Upon receipt of a Request the cFE shall auto-complete a filename."
   :rationale: "Supports filename abstraction (extensions and mount point) to support portability."

.. row:: CSV row 151
   :id: ROW_151
   :summary: "FS: Background File Dump"
   :source_id: "cES1606"
   :description: "Upon receipt of a Request cFE shall write the requested file in the background."
   :rationale: "Generic background (low priority) file write capability avoids stalling out apps and services with large file writes."

.. row:: CSV row 152
   :id: ROW_152
   :summary: "ES: Maximum Processor Resets"
   :source_id: "cES1709"
   :description: "If the cFE Core goes through `<PLATFORM_DEFINED>` Maximum Processor Resets, the cFE shall initiate a Power-On Reset of the cFE."
   :rationale: "After a <PLATFORM DEFINED> number of Processor Resets, the cFE will attempt to recover by doing a Power-on Reset."

.. row:: CSV row 153
   :id: ROW_153
   :summary: "Application Initialization"
   :source_id: "EVS1000"
   :description: "When reset, the EVS Application shall initialize the application as follows:"
   :rationale: "Ensures the Event Services (EVS) application always starts in a known, predictable, and safe default state upon a fresh boot, preventing undefined behavior"

.. row:: CSV row 154
   :id: ROW_154
   :summary: ""
   :source_id: ""
   :description: "1) Register a Critical Data Store (See EVS1001 and EVS1002)"
   :rationale: ""

.. row:: CSV row 155
   :id: ROW_155
   :summary: ""
   :source_id: ""
   :description: "2) Clear and initialize the event log (See EVS2280)"
   :rationale: ""

.. row:: CSV row 156
   :id: ROW_156
   :summary: ""
   :source_id: ""
   :description: "3) Set \"SB Event Format Mode\" to 'LONG' (Default \"SB Event Format Mode\" is configurable)"
   :rationale: ""

.. row:: CSV row 157
   :id: ROW_157
   :summary: ""
   :source_id: ""
   :description: "4) Set \"Event Message Output Port Enable States\" to 0x0001 (Default \"Event Message Output Port Enable States\" is configurable)"
   :rationale: ""

.. row:: CSV row 158
   :id: ROW_158
   :summary: ""
   :source_id: ""
   :description: "5) Set \"Event Logging Mode\" to 'DISCARD' (Default \"Event Logging Mode\" is configurable)"
   :rationale: ""

.. row:: CSV row 159
   :id: ROW_159
   :summary: ""
   :source_id: ""
   :description: "6) Set \"Event Log Enabled State\" to 'TRUE'"
   :rationale: ""

.. row:: CSV row 160
   :id: ROW_160
   :summary: ""
   :source_id: ""
   :description: "7) Issue an event message stating the EVS Application initialized, including the application version number"
   :rationale: ""

.. row:: CSV row 161
   :id: ROW_161
   :summary: "CDS Restoration Failure"
   :source_id: "EVS1001"
   :description: "When registering the CDS, if restoration of the contents fails, the EVS Application shall abort the cFE start up process and write an explanation of the failure to the system log"
   :rationale: "EVS is a critical core service. If its persistent memory (reset area) is corrupted or inaccessible, the system is fundamentally compromised. Aborting prevents the system from running blind or corrupting memory further"

.. row:: CSV row 162
   :id: ROW_162
   :summary: "CDS Restoration Success"
   :source_id: "EVS1002"
   :description: "When registering the CDS, if restoration of the contents succeeds, the EVS Application shall restore:"
   :rationale: "Allows the system to retain critical historical event data and log states across unexpected processor resets, aiding ground operators in anomaly investigation"

.. row:: CSV row 163
   :id: ROW_163
   :summary: ""
   :source_id: ""
   :description: "1) \"Event Logging Mode\" (The contents of the Event Log will be preserved if the \"Event Logging Mode\" is configured to Discard. The contents of the Event Log may be overwritten (depending on the size and contents of the log prior to the reset) if the \"Event Logging Mode\" is configured to Overwrite)"
   :rationale: ""

.. row:: CSV row 164
   :id: ROW_164
   :summary: ""
   :source_id: ""
   :description: "2) \"Event Log Full Flag\""
   :rationale: ""

.. row:: CSV row 165
   :id: ROW_165
   :summary: ""
   :source_id: ""
   :description: "3) \"Event Log Overflow Counter\""
   :rationale: ""

.. row:: CSV row 166
   :id: ROW_166
   :summary: "Counter Initialization"
   :source_id: "EVS1010"
   :description: "When reset, the EVS Application shall set the following counters to 0:"
   :rationale: "Prevent carry-over from previous execution cycles that could confuse ground operators by ensuring telemetry counters accurately reflect the activity since the last reset"

.. row:: CSV row 167
   :id: ROW_167
   :summary: ""
   :source_id: ""
   :description: "1) \"Commands Processed Counter\""
   :rationale: ""

.. row:: CSV row 168
   :id: ROW_168
   :summary: ""
   :source_id: ""
   :description: "2) \"Command Error Counter\""
   :rationale: ""

.. row:: CSV row 169
   :id: ROW_169
   :summary: ""
   :source_id: ""
   :description: "3) \"Event Messages Sent Counter\""
   :rationale: ""

.. row:: CSV row 170
   :id: ROW_170
   :summary: ""
   :source_id: ""
   :description: "4) \"Event Message Truncation Counter\""
   :rationale: ""

.. row:: CSV row 171
   :id: ROW_171
   :summary: ""
   :source_id: ""
   :description: "5) \"Unregistered Application Events Sent Counter\""
   :rationale: ""

.. row:: CSV row 172
   :id: ROW_172
   :summary: "Reset Failure"
   :source_id: "EVS1999"
   :description: "When the EVS Application fails to initialize properly, the EVS Application shall:"
   :rationale: "Ensures that if EVS cannot start, the failure is immediately broadcast to the system log so developers/operators can diagnose the fatal boot error"

.. row:: CSV row 173
   :id: ROW_173
   :summary: ""
   :source_id: ""
   :description: "1) Issue an event message containing the reason for the failure"
   :rationale: ""

.. row:: CSV row 174
   :id: ROW_174
   :summary: ""
   :source_id: ""
   :description: "2) Write to the system log that the application failed to initialize, including the return code"
   :rationale: ""

.. row:: CSV row 175
   :id: ROW_175
   :summary: ""
   :source_id: ""
   :description: "3) Exit the application"
   :rationale: ""

.. row:: CSV row 176
   :id: ROW_176
   :summary: "General Command Verification"
   :source_id: "EVS2000"
   :description: "When the EVS Application receives a command which:"
   :rationale: "Prevents the execution of malformed, accidental, or corrupt commands. Length and ID checks are critical in C to prevent buffer overflows or memory corruption."

.. row:: CSV row 177
   :id: ROW_177
   :summary: ""
   :source_id: ""
   :description: "1) Contain a CCSDS application message identifier corresponding to one of the EVS Application's subscribed messages"
   :rationale: ""

.. row:: CSV row 178
   :id: ROW_178
   :summary: ""
   :source_id: ""
   :description: "2) Contains a function code which is one of the EVS Application's defined function codes"
   :rationale: ""

.. row:: CSV row 179
   :id: ROW_179
   :summary: ""
   :source_id: ""
   :description: "3) Contains a packet length consistent with the EVS Application's defined packet structure"
   :rationale: ""

.. row:: CSV row 180
   :id: ROW_180
   :summary: ""
   :source_id: ""
   :description: "4) Passes any argument validations specified by the command requirements (EVS2XXX requirements)"
   :rationale: ""

.. row:: CSV row 181
   :id: ROW_181
   :summary: ""
   :source_id: ""
   :description: "5) Passes any additional validations as specified by the command requirements (EVS2XXX requirements)"
   :rationale: ""

.. row:: CSV row 182
   :id: ROW_182
   :summary: ""
   :source_id: ""
   :description: "the EVS Application shall accept and execute the command"
   :rationale: ""

.. row:: CSV row 183
   :id: ROW_183
   :summary: "Command Acceptance"
   :source_id: "EVS2001"
   :description: "When the EVS Application accepts a command, the EVS Application shall:"
   :rationale: "Provides immediate, verifiable feedback to ground operators that their commanded action was successfully received and executed"

.. row:: CSV row 184
   :id: ROW_184
   :summary: ""
   :source_id: ""
   :description: "1) Increment the \"Commands Processed Counter\" (except in the case of EVS2020)"
   :rationale: ""

.. row:: CSV row 185
   :id: ROW_185
   :summary: ""
   :source_id: ""
   :description: "2) Issue an informational or debug event message"
   :rationale: ""

.. row:: CSV row 186
   :id: ROW_186
   :summary: "Command Rejection"
   :source_id: "EVS2002"
   :description: "If the EVS Application receives a command which fails any of the validation specified by EVS2000, the EVS Application shall:"
   :rationale: "Prevent operators from assuming an action was taken when a command was dropped due to being invalid by providing immediate, verifiable feedback to the ground"

.. row:: CSV row 187
   :id: ROW_187
   :summary: ""
   :source_id: ""
   :description: "1) Increment the \"Command Error Counter\""
   :rationale: ""

.. row:: CSV row 188
   :id: ROW_188
   :summary: ""
   :source_id: ""
   :description: "2) Issue an error event message"
   :rationale: ""

.. row:: CSV row 189
   :id: ROW_189
   :summary: "No-Operation Command"
   :source_id: "EVS2010"
   :description: "When the EVS Application receives a \"No-Operation\" command, the EVS Application shall issue an event which contains the version information for the EVS Application"
   :rationale: "Provides a safe ping mechanism for ground operators to verify that the EVS application is alive, responsive, and communicating properly without changing system state"

.. row:: CSV row 190
   :id: ROW_190
   :summary: "Reset Counters Command"
   :source_id: "EVS2020"
   :description: "When the EVS Application receives a \"Reset Counters\" command, the EVS Application shall set the counter to the values described in EVS1010"
   :rationale: "Allows ground operators to clear accumulated telemetry counters without having to perform a disruptive software or hardware reboot"

.. row:: CSV row 191
   :id: ROW_191
   :summary: "Enable Messages by Event Type Command"
   :source_id: "EVS2100"
   :description: "When the EVS Application receives an \"Enable Messages by Event Type\" command which passes the validations specified by EVS2101, the EVS Application shall enable the future generation of event messages for the command-specified event type(s)"
   :rationale: "Allows operators to globally enable specific types of events when troubleshooting is required"

.. row:: CSV row 192
   :id: ROW_192
   :summary: "Enable Messages by Event Type Command Validation"
   :source_id: "EVS2101"
   :description: "When the EVS Application receives an \"Enable Messages by Event Type\" command, if:"
   :rationale: "Prevents execution of the enable command if the parameters are corrupted or target non-existent event types"

.. row:: CSV row 193
   :id: ROW_193
   :summary: ""
   :source_id: ""
   :description: "1) The command-specified event type state is neither 'ENABLE' nor 'DISABLE'"
   :rationale: ""

.. row:: CSV row 194
   :id: ROW_194
   :summary: ""
   :source_id: ""
   :description: "2) The command-specified event type(s) is one or more of the valid event type as described in EVS4000.6"
   :rationale: ""

.. row:: CSV row 195
   :id: ROW_195
   :summary: ""
   :source_id: ""
   :description: "the EVS Application shall reject the command"
   :rationale: ""

.. row:: CSV row 196
   :id: ROW_196
   :summary: "Disable Messages by Event Type Command"
   :source_id: "EVS2110"
   :description: "When the EVS Application receives a \"Disable Messages by Event Type\" command which passes the validations specified by EVS2111, the EVS Application shall disable the future generation of event messages for the command-specified event type"
   :rationale: "Allows operators to globally mute noisy event types to preserve limited downlink bandwidth"

.. row:: CSV row 197
   :id: ROW_197
   :summary: "Disable Messages by Event Type Command Validation"
   :source_id: "EVS2111"
   :description: "When the EVS Application receives a \"Disable Message by Event Type\" command, if:"
   :rationale: "Prevents execution of the disable command if the parameters are corrupted or target non-existent event types"

.. row:: CSV row 198
   :id: ROW_198
   :summary: ""
   :source_id: ""
   :description: "1) The command-specified event type state is neither 'ENABLE' nor 'DISABLE'"
   :rationale: ""

.. row:: CSV row 199
   :id: ROW_199
   :summary: ""
   :source_id: ""
   :description: "2) The command-specified event type(s) is one or more of the valid event type as described in EVS4000.6"
   :rationale: ""

.. row:: CSV row 200
   :id: ROW_200
   :summary: ""
   :source_id: ""
   :description: "The EVS Application shall reject the command"
   :rationale: ""

.. row:: CSV row 201
   :id: ROW_201
   :summary: "Set Event Format Mode Command"
   :source_id: "EVS2120"
   :description: "When the EVS Application receives a \"Set Event Format Mode\" command which passes the validation specified by EVS2121, the EVS Application shall:"
   :rationale: "Allows switching to a low-bandwidth format (SHORT) when the full, robust ASCII text string (LONG) is not needed by the ground"

.. row:: CSV row 202
   :id: ROW_202
   :summary: ""
   :source_id: ""
   :description: "1) Transmit event with a packet identifier and message if the command-specified format is 'LONG' or,"
   :rationale: ""

.. row:: CSV row 203
   :id: ROW_203
   :summary: ""
   :source_id: ""
   :description: "2) Transmit events with a packet identifier if the command-specified format is 'SHORT'"
   :rationale: ""

.. row:: CSV row 204
   :id: ROW_204
   :summary: ""
   :source_id: ""
   :description: "3) Set \"SB Event Format Mode\" to the command-specified value"
   :rationale: ""

.. row:: CSV row 205
   :id: ROW_205
   :summary: "Set Event Format Mode Command Validation"
   :source_id: "EVS2121"
   :description: "When the EVS Application receives a \"Set Event Format Mode\" command, if the command-specified message format is neither 'SHORT' nor 'LONG' the EVS Application shall reject the command"
   :rationale: "Ensures the format mode is strictly set to valid system states"

.. row:: CSV row 206
   :id: ROW_206
   :summary: "Enable Messages by Application and Event Type Command"
   :source_id: "EVS2130"
   :description: "When the EVS Application receives an \"Enable Messages by Application and Event Type\" command which passes the validation specified by EVS2131, the EVS Application shall enable the future generation of event messages for the command-specified application and event type"
   :rationale: "Provides control to turn on specific event types (like DEBUG) for only one specific app being investigated"

.. row:: CSV row 207
   :id: ROW_207
   :summary: "Enable Messages by Application and Event Type Command Validation"
   :source_id: "EVS2131"
   :description: "When the EVS Application receives an \"Enable Message by Application and Event Type\" command, if:"
   :rationale: "Validates the target app and event type exist before attempting to enable them"

.. row:: CSV row 208
   :id: ROW_208
   :summary: ""
   :source_id: ""
   :description: "1) The command-specified event type state is neither 'ENABLE' nor 'DISABLE'"
   :rationale: ""

.. row:: CSV row 209
   :id: ROW_209
   :summary: ""
   :source_id: ""
   :description: "2) The command-specified event type(s) is one or more of the valid event type as described in EVS4000.6"
   :rationale: ""

.. row:: CSV row 210
   :id: ROW_210
   :summary: ""
   :source_id: ""
   :description: "3) The command-specified application is not registered with EVS"
   :rationale: ""

.. row:: CSV row 211
   :id: ROW_211
   :summary: ""
   :source_id: ""
   :description: "4) The command-specified application's identifier is invalid"
   :rationale: ""

.. row:: CSV row 212
   :id: ROW_212
   :summary: ""
   :source_id: ""
   :description: "the EVS Application shall reject the command"
   :rationale: ""

.. row:: CSV row 213
   :id: ROW_213
   :summary: "Disable Messages by Application and Event Type Command"
   :source_id: "EVS2140"
   :description: "When the EVS Application receives a \"Disable Messages by Application and Event Type\" command which passes the validation specified by EVS2141, the EVS Application shall disable the future generation of event messages for the command-specified application and event type"
   :rationale: "Saves bandwidth by providing control to mute specific event types for only one specific app"

.. row:: CSV row 214
   :id: ROW_214
   :summary: "Disable Messages by Application and Event Type Command Validation"
   :source_id: "EVS2141"
   :description: "When the EVS Application receives a \"Disable Messages by Application and Event Type\" command, if:"
   :rationale: "Validates the target app and event type exist before attempting to disable them"

.. row:: CSV row 215
   :id: ROW_215
   :summary: ""
   :source_id: ""
   :description: "1) The command-specified event type state is neither 'ENABLE' nor 'DISABLE'"
   :rationale: ""

.. row:: CSV row 216
   :id: ROW_216
   :summary: ""
   :source_id: ""
   :description: "2) The command-specified event type(s) is one or more of the valid event type as described in EVS4000.6"
   :rationale: ""

.. row:: CSV row 217
   :id: ROW_217
   :summary: ""
   :source_id: ""
   :description: "3) The command-specified application is not registered with EVS"
   :rationale: ""

.. row:: CSV row 218
   :id: ROW_218
   :summary: ""
   :source_id: ""
   :description: "4) The command-specified application's identifier is invalid"
   :rationale: ""

.. row:: CSV row 219
   :id: ROW_219
   :summary: ""
   :source_id: ""
   :description: "the EVS Application shall reject the command"
   :rationale: ""

.. row:: CSV row 220
   :id: ROW_220
   :summary: "Enable Messages by Application Command"
   :source_id: "EVS2150"
   :description: "When the EVS Application receives an \"Enable Messages by Application\" command which passes the validation specific by EVS2151, the EVS Application shall enable the future generation of event messages for the command-specified application"
   :rationale: "Allows the ground to globally re-enable an application's ability to send any events"

.. row:: CSV row 221
   :id: ROW_221
   :summary: "Enable Messages by Application Command Validation"
   :source_id: "EVS2151"
   :description: "When the EVS Application receives an \"Enable Messages by Application\" command, if:"
   :rationale: "Ensures the application actually exists before changing its global enable state"

.. row:: CSV row 222
   :id: ROW_222
   :summary: ""
   :source_id: ""
   :description: "1) The command-specified application is not registered with EVS"
   :rationale: ""

.. row:: CSV row 223
   :id: ROW_223
   :summary: ""
   :source_id: ""
   :description: "2) The command-specified application's identifier is invalid"
   :rationale: ""

.. row:: CSV row 224
   :id: ROW_224
   :summary: ""
   :source_id: ""
   :description: "the EVS Application shall reject the command"
   :rationale: ""

.. row:: CSV row 225
   :id: ROW_225
   :summary: "Disable Messages by Application Command"
   :source_id: "EVS2160"
   :description: "When the EVS Application receives a \"Disable Messages by Application\" command which passes the validation specified by EVS2161, the EVS Application shall disable the future generation of event message for the command-specified application"
   :rationale: "Allows the ground to completely silence a noisy or malfunctioning application from spamming the system"

.. row:: CSV row 226
   :id: ROW_226
   :summary: "Disable Messages by Application Command Validation"
   :source_id: "EVS2161"
   :description: "When the EVS Application receives a \"Disable Messages by Application\" command, if:"
   :rationale: "Ensures the application actually exists before changing its global disable state"

.. row:: CSV row 227
   :id: ROW_227
   :summary: ""
   :source_id: ""
   :description: "1) The command-specified application is not registered with EVS"
   :rationale: ""

.. row:: CSV row 228
   :id: ROW_228
   :summary: ""
   :source_id: ""
   :description: "2) The command-specified application's identifier is invalid"
   :rationale: ""

.. row:: CSV row 229
   :id: ROW_229
   :summary: ""
   :source_id: ""
   :description: "the EVS Application shall reject the command"
   :rationale: ""

.. row:: CSV row 230
   :id: ROW_230
   :summary: "Reset Application Counter Command"
   :source_id: "EVS2170"
   :description: "When the EVS Application receives a \"Reset Application Counter\" command which passes the validation specified by EVS2171, the EVS application shall for the command-specified application:"
   :rationale: "Allows operators to clear squelch and event counters for a specific application to monitor its behavior fresh"

.. row:: CSV row 231
   :id: ROW_231
   :summary: ""
   :source_id: ""
   :description: "1) Set the \"Application Event Messages Sent Counter\" to 0"
   :rationale: ""

.. row:: CSV row 232
   :id: ROW_232
   :summary: ""
   :source_id: ""
   :description: "2) \"Application Event Messages Squelched Counter\" to 0 (this lets events for this application be issued again, rather than squelched)"
   :rationale: ""

.. row:: CSV row 233
   :id: ROW_233
   :summary: "Reset Application Counter Command Validation"
   :source_id: "EVS2171"
   :description: "When the EVS Application receives a \"Reset Application Counter\" command, if:"
   :rationale: "Ensures the application actually exists before attempting to reset its counters"

.. row:: CSV row 234
   :id: ROW_234
   :summary: ""
   :source_id: ""
   :description: "1) The command-specified application is not registered with EVS"
   :rationale: ""

.. row:: CSV row 235
   :id: ROW_235
   :summary: ""
   :source_id: ""
   :description: "2) The command-specified application's identifier is invalid"
   :rationale: ""

.. row:: CSV row 236
   :id: ROW_236
   :summary: ""
   :source_id: ""
   :description: "the EVS Application shall reject the command"
   :rationale: ""

.. row:: CSV row 237
   :id: ROW_237
   :summary: "Set Event Filter Command"
   :source_id: "EVS2180"
   :description: "When the EVS Application receives a \"Set Event Filter\" command which passes the validation specified by EVS2181, the EVS Application shall set the command-specified application's event filter to the command-specified event filter output mask for the command-specified event identifier"
   :rationale: "Prevent repeating errors from flooding telemetry by allowing the configuration of how often a specific event ID is sent"

.. row:: CSV row 238
   :id: ROW_238
   :summary: "Set Event Filter Command Validation"
   :source_id: "EVS2181"
   :description: "When the EVS Application receives a \"Set Event Filter\" command, if:"
   :rationale: "Ensures the target app, event ID, and mask are valid to prevent misconfiguration of the filter"

.. row:: CSV row 239
   :id: ROW_239
   :summary: ""
   :source_id: ""
   :description: "1) The command-specified application is not registered with EVS"
   :rationale: ""

.. row:: CSV row 240
   :id: ROW_240
   :summary: ""
   :source_id: ""
   :description: "2) The command-specified application's identifier is invalid"
   :rationale: ""

.. row:: CSV row 241
   :id: ROW_241
   :summary: ""
   :source_id: ""
   :description: "3) The command-specified event identifier is not registered for event filtering"
   :rationale: ""

.. row:: CSV row 242
   :id: ROW_242
   :summary: ""
   :source_id: ""
   :description: "4) The command-specified event filter output mask is greater than 0xFF"
   :rationale: ""

.. row:: CSV row 243
   :id: ROW_243
   :summary: ""
   :source_id: ""
   :description: "the EVS Application shall reject the command"
   :rationale: ""

.. row:: CSV row 244
   :id: ROW_244
   :summary: "Enable Ports Command"
   :source_id: "EVS2190"
   :description: "When the EVS Application receives an \"Enable Ports\" command which passes the validation specified in EVS2191, the EVS Application shall set the command-specified event message port(s) to an enabled state"
   :rationale: "Allows routing of messages to physical hardware ports for lab debugging"

.. row:: CSV row 245
   :id: ROW_245
   :summary: "Enable Ports Command Validation"
   :source_id: "EVS2191"
   :description: "When the EVS Application receives an \"Enable Ports\" command, if:"
   :rationale: "Ensures the requested port mask is within the supported hardware/software limits"

.. row:: CSV row 246
   :id: ROW_246
   :summary: ""
   :source_id: ""
   :description: "1) The command-specified event message port does not match the ports defined in EVS4050"
   :rationale: ""

.. row:: CSV row 247
   :id: ROW_247
   :summary: ""
   :source_id: ""
   :description: "2) The command-specified event message port(s) is/are 0x00"
   :rationale: ""

.. row:: CSV row 248
   :id: ROW_248
   :summary: ""
   :source_id: ""
   :description: "3) The command-specified event message port(s) is/are greater than 0x0F (the reason for using 0x0F is unknown right now, except for ease of use for developers)"
   :rationale: ""

.. row:: CSV row 249
   :id: ROW_249
   :summary: ""
   :source_id: ""
   :description: "the EVS Application shall reject the command"
   :rationale: ""

.. row:: CSV row 250
   :id: ROW_250
   :summary: "Disable Ports Command"
   :source_id: "EVS2200"
   :description: "When the EVS Application receives a \"Disable Ports\" command which passes the validation specified in EVS2201, the EVS Application shall set the command-specified event message port to a disabled state"
   :rationale: "Allows turning off hardware port routing during flight to save CPU cycles and I/O bus bandwidth"

.. row:: CSV row 251
   :id: ROW_251
   :summary: "Disable Ports Command Validation"
   :source_id: "EVS2201"
   :description: "When the EVS Application receives an \"Disable Ports\" command, if:"
   :rationale: "Ensures the requested port mask to disable is within supported limits"

.. row:: CSV row 252
   :id: ROW_252
   :summary: ""
   :source_id: ""
   :description: "1) The command-specified event message port does not match the ports defined in EVS4050"
   :rationale: ""

.. row:: CSV row 253
   :id: ROW_253
   :summary: ""
   :source_id: ""
   :description: "2) The command-specified event message port(s) is/are 0x00"
   :rationale: ""

.. row:: CSV row 254
   :id: ROW_254
   :summary: ""
   :source_id: ""
   :description: "3) The command-specified event message port(s) is/are greater than 0x0F (the reason for using 0x0F is unknown right now, except for ease of developers)"
   :rationale: ""

.. row:: CSV row 255
   :id: ROW_255
   :summary: ""
   :source_id: ""
   :description: "the EVS Application shall reject the command"
   :rationale: ""

.. row:: CSV row 256
   :id: ROW_256
   :summary: "Reset Event Filter Command"
   :source_id: "EVS2210"
   :description: "When the EVS Application receives a \"Reset Event Filter\" command which passes the validation specified in EVS2211, the EVS Application shall set the event messages requested counter to 0 for the event filter associated with the command-specified application and command-specified event identifier."
   :rationale: "Allows operators to manually unlock a specific event filter that has reached its maximum suppression count"

.. row:: CSV row 257
   :id: ROW_257
   :summary: "Reset Event Filter Command Validation"
   :source_id: "EVS2211"
   :description: "When the EVS Application receives a \"Reset Event Filter\" command, if:"
   :rationale: "Ensures the app and filter exist before attempting to reset the filter count"

.. row:: CSV row 258
   :id: ROW_258
   :summary: ""
   :source_id: ""
   :description: "1) The command-specified application is not registered with EVS"
   :rationale: ""

.. row:: CSV row 259
   :id: ROW_259
   :summary: ""
   :source_id: ""
   :description: "2) The command-specified application's identifier is invalid"
   :rationale: ""

.. row:: CSV row 260
   :id: ROW_260
   :summary: ""
   :source_id: ""
   :description: "3) The command-specified event identifier is not registered for event filtering"
   :rationale: ""

.. row:: CSV row 261
   :id: ROW_261
   :summary: ""
   :source_id: ""
   :description: "the EVS Application shall reject the command"
   :rationale: ""

.. row:: CSV row 262
   :id: ROW_262
   :summary: "Reset All Event Filters Command"
   :source_id: "EVS2220"
   :description: "When the EVS Application receives a \"Reset All Event Filters\" command which passes the validation specified in EVS2221, the EVS Application shall set every event filter counter to zero for the command-specified application."
   :rationale: "Return applications to their baseline reporting by allowing operators to clear all active filters for an application at once"

.. row:: CSV row 263
   :id: ROW_263
   :summary: "Reset All Event Filters Command Validation"
   :source_id: "EVS2221"
   :description: "When the EVS Application receives a \"Reset All Event Filters\" command, if:"
   :rationale: "Ensures the application exists before attempting to clear all of its filters"

.. row:: CSV row 264
   :id: ROW_264
   :summary: ""
   :source_id: ""
   :description: "1) The command-specified application is not registered with EVS"
   :rationale: ""

.. row:: CSV row 265
   :id: ROW_265
   :summary: ""
   :source_id: ""
   :description: "2) The command-specified application's identifier is invalid"
   :rationale: ""

.. row:: CSV row 266
   :id: ROW_266
   :summary: ""
   :source_id: ""
   :description: "the EVS Application shall reject the command"
   :rationale: ""

.. row:: CSV row 267
   :id: ROW_267
   :summary: "Add Event Filter Command"
   :source_id: "EVS2230"
   :description: "When the EVS Application receives an \"Add Event Filter\" command which passes the validation specified in EVS2231, the EVS Application shall add a command-specified event filter for the command-specified event identifier associated with the command-specified application and set the messages requested counter to 0"
   :rationale: "Allows dynamic creation of new filters in flight if an unexpected error begins spamming the bus"

.. row:: CSV row 268
   :id: ROW_268
   :summary: "Add Event Filter Command Validation"
   :source_id: "EVS2231"
   :description: "When the EVS Application receives an \"Add Event Filter\" command, if:"
   :rationale: "Prevents exceeding the maximum allocated memory for filters and prevents duplicate filter entries"

.. row:: CSV row 269
   :id: ROW_269
   :summary: ""
   :source_id: ""
   :description: "1) Adding the command-specified event filter would create more than 8 event filters"
   :rationale: ""

.. row:: CSV row 270
   :id: ROW_270
   :summary: ""
   :source_id: ""
   :description: "2) The command-specified application is not registered with EVS"
   :rationale: ""

.. row:: CSV row 271
   :id: ROW_271
   :summary: ""
   :source_id: ""
   :description: "3) The command-specified application's identifier is invalid"
   :rationale: ""

.. row:: CSV row 272
   :id: ROW_272
   :summary: ""
   :source_id: ""
   :description: "4) The command-specified event filter output mask is greater than 0xFF"
   :rationale: ""

.. row:: CSV row 273
   :id: ROW_273
   :summary: ""
   :source_id: ""
   :description: "5) The command-specified event identifier for the command-specified application is already being filtered"
   :rationale: ""

.. row:: CSV row 274
   :id: ROW_274
   :summary: ""
   :source_id: ""
   :description: "the EVS Application shall reject the command"
   :rationale: ""

.. row:: CSV row 275
   :id: ROW_275
   :summary: "Delete Event Filter Command"
   :source_id: "EVS2240"
   :description: "When the EVS Application receives a \"Delete Event Filter\" command which passes the validation specified in EVS2241, the EVS Application shall delete the event filter for the command-specified event identifier associated with the command-specified application"
   :rationale: "Allows operators to remove a filter once an anomaly is resolved or if the filter slot is needed for something else"

.. row:: CSV row 276
   :id: ROW_276
   :summary: "Delete Event Filter Command Validation"
   :source_id: "EVS2241"
   :description: "When the EVS Application receives a \"Delete Event Filter\" command, if:"
   :rationale: "Ensures the filter actually exists before attempting to delete it"

.. row:: CSV row 277
   :id: ROW_277
   :summary: ""
   :source_id: ""
   :description: "1) The command-specified application is not registered with EVS"
   :rationale: ""

.. row:: CSV row 278
   :id: ROW_278
   :summary: ""
   :source_id: ""
   :description: "2) The command-specified application's identifier is invalid"
   :rationale: ""

.. row:: CSV row 279
   :id: ROW_279
   :summary: ""
   :source_id: ""
   :description: "3) The command-specified event identifier is not registered for event filtering"
   :rationale: ""

.. row:: CSV row 280
   :id: ROW_280
   :summary: ""
   :source_id: ""
   :description: "the EVS Application shall reject the command"
   :rationale: ""

.. row:: CSV row 281
   :id: ROW_281
   :summary: "Write Application Data to File Command"
   :source_id: "EVS2250"
   :description: "When the EVS Application receives a \"Write Application Data to File\" command, the EVS Application shall write to the command-specified file name or a default file name (configurable if the file name is a valid path) if no command-specified file is given, the following:"
   :rationale: "Provides a mechanism to dump the complete internal state of EVS to a file for offline ground analysis"

.. row:: CSV row 282
   :id: ROW_282
   :summary: ""
   :source_id: ""
   :description: "1) Application ID"
   :rationale: ""

.. row:: CSV row 283
   :id: ROW_283
   :summary: ""
   :source_id: ""
   :description: "2) \"Application Event Services Enable Status\""
   :rationale: ""

.. row:: CSV row 284
   :id: ROW_284
   :summary: ""
   :source_id: ""
   :description: "3) \"Application Event Messages Sent Counter\""
   :rationale: ""

.. row:: CSV row 285
   :id: ROW_285
   :summary: ""
   :source_id: ""
   :description: "4) Event Types Active Flag"
   :rationale: ""

.. row:: CSV row 286
   :id: ROW_286
   :summary: ""
   :source_id: ""
   :description: "5) \"Application Event Messages Squelched Counter\""
   :rationale: ""

.. row:: CSV row 287
   :id: ROW_287
   :summary: ""
   :source_id: ""
   :description: "6) Event Filter Data"
   :rationale: ""

.. row:: CSV row 288
   :id: ROW_288
   :summary: ""
   :source_id: ""
   :description: "    1) Event identifier"
   :rationale: ""

.. row:: CSV row 289
   :id: ROW_289
   :summary: ""
   :source_id: ""
   :description: "    2) Event filter output mask"
   :rationale: ""

.. row:: CSV row 290
   :id: ROW_290
   :summary: ""
   :source_id: ""
   :description: "    3) Event filter count"
   :rationale: ""

.. row:: CSV row 291
   :id: ROW_291
   :summary: ""
   :source_id: ""
   :description: "for all applications registered with the EVS Application"
   :rationale: ""

.. row:: CSV row 292
   :id: ROW_292
   :summary: "Write Event Log Data to File Command"
   :source_id: "EVS2260"
   :description: "When the EVS Application receives a \"Write Event Log Data to File\" command, the EVS Application shall write to the command-specified file name or a default file name (configurable if the file name is a valid path) if no command-specified file name is given, the following:"
   :rationale: "Allows downlinking the full chronological history of events that occurred while out of ground station contact"

.. row:: CSV row 293
   :id: ROW_293
   :summary: ""
   :source_id: ""
   :description: "1) Index of the next entry in the event log"
   :rationale: ""

.. row:: CSV row 294
   :id: ROW_294
   :summary: ""
   :source_id: ""
   :description: "2) The number of entries in the event log"
   :rationale: ""

.. row:: CSV row 295
   :id: ROW_295
   :summary: ""
   :source_id: ""
   :description: "3) \"Event Log Full Flag\""
   :rationale: ""

.. row:: CSV row 296
   :id: ROW_296
   :summary: ""
   :source_id: ""
   :description: "4) \"Event Logging Mode\""
   :rationale: ""

.. row:: CSV row 297
   :id: ROW_297
   :summary: ""
   :source_id: ""
   :description: "5) \"Event Log Overflow Counter\""
   :rationale: ""

.. row:: CSV row 298
   :id: ROW_298
   :summary: ""
   :source_id: ""
   :description: "6) Every entry in the event log"
   :rationale: ""

.. row:: CSV row 299
   :id: ROW_299
   :summary: "Set Event Log Mode Command"
   :source_id: "EVS2270"
   :description: "When the EVS Application receives a \"Set Event Log Mode\" command which passes the validation specified in EVS2271, the EVS Application shall set \"Event Logging Mode\" to the command-specified event log mode"
   :rationale: "Allows operators to choose between capturing the first events of an anomaly (DISCARD) or the most recent (OVERWRITE)"

.. row:: CSV row 300
   :id: ROW_300
   :summary: "Set Event Log Mode Command Validation"
   :source_id: "EVS2271"
   :description: "When the EVS Application receives a \"Set Event Log Mode\" command, if the command-specified event log mode is neither 'OVERWRITE' nor 'DISCARD' the EVS Application shall reject the command"
   :rationale: "Ensures the log mode is set to a strictly valid state"

.. row:: CSV row 301
   :id: ROW_301
   :summary: "Clear Event Log Command"
   :source_id: "EVS2280"
   :description: "When the EVS Application receives a \"Clear Event Log\" command, the EVS Application shall set the following:"
   :rationale: "Allows operators to flush the internal memory log manually to capture a new, clean set of events"

.. row:: CSV row 302
   :id: ROW_302
   :summary: ""
   :source_id: ""
   :description: "1) Reset to the beginning of the event log"
   :rationale: ""

.. row:: CSV row 303
   :id: ROW_303
   :summary: ""
   :source_id: ""
   :description: "2) Set the number of entries in the event log to 0"
   :rationale: ""

.. row:: CSV row 304
   :id: ROW_304
   :summary: ""
   :source_id: ""
   :description: "3) \"Event Log Full Flag\" to 'FALSE'"
   :rationale: ""

.. row:: CSV row 305
   :id: ROW_305
   :summary: ""
   :source_id: ""
   :description: "4) \"Event Log Overflow Counter\" to 0"
   :rationale: ""

.. row:: CSV row 306
   :id: ROW_306
   :summary: ""
   :source_id: ""
   :description: "5) Remove all entry information from the event log"
   :rationale: ""

.. row:: CSV row 307
   :id: ROW_307
   :summary: "Housekeeping Telemetry Packet"
   :source_id: "EVS3000"
   :description: "When the EVS Application receives a Housekeeping Request, the EVS Application shall generate a timestamped housekeeping telemetry packet containing (minimally):"
   :rationale: "Provides a periodic, low-bandwidth heartbeat so operators can monitor the health and status of the EVS application"

.. row:: CSV row 308
   :id: ROW_308
   :summary: ""
   :source_id: ""
   :description: "1) \"Commands Processed Counter\""
   :rationale: ""

.. row:: CSV row 309
   :id: ROW_309
   :summary: ""
   :source_id: ""
   :description: "2) \"Command Error Counter\""
   :rationale: ""

.. row:: CSV row 310
   :id: ROW_310
   :summary: ""
   :source_id: ""
   :description: "3) \"SB Event Format Mode\""
   :rationale: ""

.. row:: CSV row 311
   :id: ROW_311
   :summary: ""
   :source_id: ""
   :description: "4) \"Event Messages Sent Counter\""
   :rationale: ""

.. row:: CSV row 312
   :id: ROW_312
   :summary: ""
   :source_id: ""
   :description: "5) \"Event Message Truncation Counter\""
   :rationale: ""

.. row:: CSV row 313
   :id: ROW_313
   :summary: ""
   :source_id: ""
   :description: "6) \"Unregistered Application Events Sent Counter\""
   :rationale: ""

.. row:: CSV row 314
   :id: ROW_314
   :summary: ""
   :source_id: ""
   :description: "7) \"Event Message Output Port Enable States\""
   :rationale: ""

.. row:: CSV row 315
   :id: ROW_315
   :summary: ""
   :source_id: ""
   :description: "8) \"Event Log Full Flag\""
   :rationale: ""

.. row:: CSV row 316
   :id: ROW_316
   :summary: ""
   :source_id: ""
   :description: "9) \"Event Logging Mode\""
   :rationale: ""

.. row:: CSV row 317
   :id: ROW_317
   :summary: ""
   :source_id: ""
   :description: "10) \"Event Log Overflow Counter\""
   :rationale: ""

.. row:: CSV row 318
   :id: ROW_318
   :summary: ""
   :source_id: ""
   :description: "11) \"Event Log State\""
   :rationale: ""

.. row:: CSV row 319
   :id: ROW_319
   :summary: ""
   :source_id: ""
   :description: "12) For each registered application:"
   :rationale: ""

.. row:: CSV row 320
   :id: ROW_320
   :summary: ""
   :source_id: ""
   :description: "    1) \"Application Event Messages Sent Counter\""
   :rationale: ""

.. row:: CSV row 321
   :id: ROW_321
   :summary: ""
   :source_id: ""
   :description: "    2) \"Application Event Services Enable Status\""
   :rationale: ""

.. row:: CSV row 322
   :id: ROW_322
   :summary: ""
   :source_id: ""
   :description: "    3) \"Application Event Messages Squelched Counter\""
   :rationale: ""

.. row:: CSV row 323
   :id: ROW_323
   :summary: "Event Message Generation"
   :source_id: "EVS4000"
   :description: "When the EVS Application receives a request to generate an event message the EVS Application shall generate an event if:"
   :rationale: "The core gatekeeper mechanism that ensures only valid, enabled, and un-squelched events use system resources"

.. row:: CSV row 324
   :id: ROW_324
   :summary: ""
   :source_id: ""
   :description: "1) The requesting application is registered with the EVS Application"
   :rationale: ""

.. row:: CSV row 325
   :id: ROW_325
   :summary: ""
   :source_id: ""
   :description: "2) The request-specified event identifier and the request-specified event type is not filtered for the requesting application (See EVS4021 and EVS4022)"
   :rationale: ""

.. row:: CSV row 326
   :id: ROW_326
   :summary: ""
   :source_id: ""
   :description: "3) The requesting application isn't flooding the EVS Application with event message generation requests"
   :rationale: ""

.. row:: CSV row 327
   :id: ROW_327
   :summary: ""
   :source_id: ""
   :description: "4) The requesting application's \"Application Event Services Enable Status\" is 'ENABLED'"
   :rationale: ""

.. row:: CSV row 328
   :id: ROW_328
   :summary: ""
   :source_id: ""
   :description: "5) The requesting application's event type enabled status is 'ENABLED' for the event type of the request-specified event message"
   :rationale: ""

.. row:: CSV row 329
   :id: ROW_329
   :summary: ""
   :source_id: ""
   :description: "6) The request-specified event type is one of the following types:"
   :rationale: ""

.. row:: CSV row 330
   :id: ROW_330
   :summary: ""
   :source_id: ""
   :description: "    1) 'DEBUG'"
   :rationale: ""

.. row:: CSV row 331
   :id: ROW_331
   :summary: ""
   :source_id: ""
   :description: "    2) 'INFORMATIONAL'"
   :rationale: ""

.. row:: CSV row 332
   :id: ROW_332
   :summary: ""
   :source_id: ""
   :description: "    3) 'ERROR'"
   :rationale: ""

.. row:: CSV row 333
   :id: ROW_333
   :summary: ""
   :source_id: ""
   :description: "    4) 'CRITICAL'"
   :rationale: ""

.. row:: CSV row 334
   :id: ROW_334
   :summary: "Long Event Message Format"
   :source_id: "EVS4001"
   :description: "When the EVS Application receives a request to generate an event message and that request passes the criteria in EVS4000, if \"SB Event Format Mode\" is 'LONG' then the generated event message should have the following components:"
   :rationale: "Standardizes the format of long messages so ground software can reliably parse text-based telemetry"

.. row:: CSV row 335
   :id: ROW_335
   :summary: ""
   :source_id: ""
   :description: "1) Packet ID"
   :rationale: ""

.. row:: CSV row 336
   :id: ROW_336
   :summary: ""
   :source_id: ""
   :description: "    1) Name of requesting application"
   :rationale: ""

.. row:: CSV row 337
   :id: ROW_337
   :summary: ""
   :source_id: ""
   :description: "    2) Request-specified event identifier"
   :rationale: ""

.. row:: CSV row 338
   :id: ROW_338
   :summary: ""
   :source_id: ""
   :description: "    3) Request-specified event type"
   :rationale: ""

.. row:: CSV row 339
   :id: ROW_339
   :summary: ""
   :source_id: ""
   :description: "    4) Spacecraft identifier"
   :rationale: ""

.. row:: CSV row 340
   :id: ROW_340
   :summary: ""
   :source_id: ""
   :description: "    5) Processor identifier"
   :rationale: ""

.. row:: CSV row 341
   :id: ROW_341
   :summary: ""
   :source_id: ""
   :description: "2) Request-specified message"
   :rationale: ""

.. row:: CSV row 342
   :id: ROW_342
   :summary: "Short Event Message Format"
   :source_id: "EVS4002"
   :description: "When the EVS Application receives a request to generate an event message and that request passes the criteria in EVS4000, if \"SB Event Format Mode\" is 'SHORT' then the generated event message should have the following components:"
   :rationale: "Standardizes the format of short messages so ground software can reliably parse ID-based telemetry"

.. row:: CSV row 343
   :id: ROW_343
   :summary: ""
   :source_id: ""
   :description: "1) Packet ID"
   :rationale: ""

.. row:: CSV row 344
   :id: ROW_344
   :summary: ""
   :source_id: ""
   :description: "    1) Name of requesting application"
   :rationale: ""

.. row:: CSV row 345
   :id: ROW_345
   :summary: ""
   :source_id: ""
   :description: "    2) Request-specified event identifier"
   :rationale: ""

.. row:: CSV row 346
   :id: ROW_346
   :summary: ""
   :source_id: ""
   :description: "    3) Request-specified event type"
   :rationale: ""

.. row:: CSV row 347
   :id: ROW_347
   :summary: ""
   :source_id: ""
   :description: "    4) Spacecraft identifier"
   :rationale: ""

.. row:: CSV row 348
   :id: ROW_348
   :summary: ""
   :source_id: ""
   :description: "    5) Processor identifier"
   :rationale: ""

.. row:: CSV row 349
   :id: ROW_349
   :summary: "Supported Event Data Types"
   :source_id: "EVS4003"
   :description: "When the EVS Application receives a request to generate an event message and that request passes the criteria in EVS4000, if \"SB Event Format Mode\" is 'LONG', the EVS Application shall accept the following data types in the request-specified event data:"
   :rationale: "Ensures EVS can handle standard C numeric data types natively when formatting event text"

.. row:: CSV row 350
   :id: ROW_350
   :summary: ""
   :source_id: ""
   :description: "1) Signed Character"
   :rationale: ""

.. row:: CSV row 351
   :id: ROW_351
   :summary: ""
   :source_id: ""
   :description: "2) Short Integer"
   :rationale: ""

.. row:: CSV row 352
   :id: ROW_352
   :summary: ""
   :source_id: ""
   :description: "3) Unsigned Short Integer"
   :rationale: ""

.. row:: CSV row 353
   :id: ROW_353
   :summary: ""
   :source_id: ""
   :description: "4) Long Integer"
   :rationale: ""

.. row:: CSV row 354
   :id: ROW_354
   :summary: ""
   :source_id: ""
   :description: "5) Unsigned Long Integer"
   :rationale: ""

.. row:: CSV row 355
   :id: ROW_355
   :summary: "Unregistered Application Event Generation"
   :source_id: "EVS4004"
   :description: "When the EVS Application receives a request to generate an event message, if the requesting application has not been registered the EVS Application shall increment the \"Unregistered Application Events Sent Counter\" and send an event message stating that the application is not registered"
   :rationale: "Warns developers/operators if an application is attempting to use system services without properly initializing first"

.. row:: CSV row 356
   :id: ROW_356
   :summary: "Event Message Truncation"
   :source_id: "EVS4005"
   :description: "When the EVS Application receives a request to generate an event message and that request passes the criteria in EVS4000, if the number of characters in the event data is greater than the 120, the EVS Application shall truncate the event data with a '$' and increment \"Event Message Truncation Counter\""
   :rationale: "Prevents buffer overflows and memory corruption by enforcing a strict maximum size on event strings"

.. row:: CSV row 357
   :id: ROW_357
   :summary: ""
   :source_id: ""
   :description: "* The number of characters allowed in an event message is configurable"
   :rationale: ""

.. row:: CSV row 358
   :id: ROW_358
   :summary: ""
   :source_id: ""
   :description: "* The event message truncation character ('$' in this case) is configurable"
   :rationale: ""

.. row:: CSV row 359
   :id: ROW_359
   :summary: "Event Message Generation with a Specific Application Identifier"
   :source_id: "EVS4006"
   :description: "When the EVS Application receives a request to generate an event message and that request passes the criteria in EVS4000, the EVS Application shall set the application identifier in the event data to the request-specified value"
   :rationale: "Allows system-level services to generate events on behalf of other applications accurately"

.. row:: CSV row 360
   :id: ROW_360
   :summary: "Event Message Generation with a Specific Time"
   :source_id: "EVS4007"
   :description: "When the EVS Application receives a request to generate an event message and that request passes the criteria in EVS4000, the EVS Application shall set the time in the event data to the request-specified time"
   :rationale: "Allows exact timestamping of events when the generation time differs from the reporting time"

.. row:: CSV row 361
   :id: ROW_361
   :summary: "Application Registration"
   :source_id: "EVS4010"
   :description: "When the EVS Application receives an application's request to register, the EVS Application shall:"
   :rationale: "Ensures applications are properly configured in the EVS tracking arrays before they can use the service"

.. row:: CSV row 362
   :id: ROW_362
   :summary: ""
   :source_id: ""
   :description: "1) Verify that the request-specified event filter is a valid event filter type as described in EVS4020"
   :rationale: ""

.. row:: CSV row 363
   :id: ROW_363
   :summary: ""
   :source_id: ""
   :description: "2) Store the following for each request-specified event filter:"
   :rationale: ""

.. row:: CSV row 364
   :id: ROW_364
   :summary: ""
   :source_id: ""
   :description: "    1) Event identifier"
   :rationale: ""

.. row:: CSV row 365
   :id: ROW_365
   :summary: ""
   :source_id: ""
   :description: "    2) Output controller"
   :rationale: ""

.. row:: CSV row 366
   :id: ROW_366
   :summary: ""
   :source_id: ""
   :description: "3) Set \"Application Event Services Enable Status\" for the registering application to 'TRUE' for the requesting application"
   :rationale: ""

.. row:: CSV row 367
   :id: ROW_367
   :summary: ""
   :source_id: ""
   :description: "4) Set \"Application Event Messages Squelched Counter\" to 32000 for the requesting application"
   :rationale: ""

.. row:: CSV row 368
   :id: ROW_368
   :summary: ""
   :source_id: ""
   :description: "* \"Application Event Messages Squelched Counter\" initial value is configurable"
   :rationale: ""

.. row:: CSV row 369
   :id: ROW_369
   :summary: ""
   :source_id: ""
   :description: "5) Set \"Application Event Messages Sent Counter\" to 0 for the requesting application"
   :rationale: ""

.. row:: CSV row 370
   :id: ROW_370
   :summary: ""
   :source_id: ""
   :description: "6) Set the event type states for the registering application to the following:"
   :rationale: ""

.. row:: CSV row 371
   :id: ROW_371
   :summary: ""
   :source_id: ""
   :description: "* See EVS4000.8 for valid event types"
   :rationale: ""

.. row:: CSV row 372
   :id: ROW_372
   :summary: ""
   :source_id: ""
   :description: "    1) 'CRITICAL' to 'ENABLED'"
   :rationale: ""

.. row:: CSV row 373
   :id: ROW_373
   :summary: ""
   :source_id: ""
   :description: "    2) 'ERROR' to 'ENABLED'"
   :rationale: ""

.. row:: CSV row 374
   :id: ROW_374
   :summary: ""
   :source_id: ""
   :description: "    3) 'INFORMATIONAL' to 'ENABLED'"
   :rationale: ""

.. row:: CSV row 375
   :id: ROW_375
   :summary: ""
   :source_id: ""
   :description: "    4) 'DEBUG' to 'DISABLED'"
   :rationale: ""

.. row:: CSV row 376
   :id: ROW_376
   :summary: "Valid Event Filter"
   :source_id: "EVS4020"
   :description: "A valid event filter has the following:"
   :rationale: "Defines the minimum necessary data structure required to accurately filter events"

.. row:: CSV row 377
   :id: ROW_377
   :summary: ""
   :source_id: ""
   :description: "1) Event identifier"
   :rationale: ""

.. row:: CSV row 378
   :id: ROW_378
   :summary: ""
   :source_id: ""
   :description: "2) Output controller"
   :rationale: ""

.. row:: CSV row 379
   :id: ROW_379
   :summary: ""
   :source_id: ""
   :description: "3) Messages requested counter"
   :rationale: ""

.. row:: CSV row 380
   :id: ROW_380
   :summary: "Event Filter Trigger"
   :source_id: "EVS4021"
   :description: "When the EVS Application receives a request to generate an event message and that request passes the criteria in EVS4000, the requesting application's event filter output controller and messages requested counter for the request-provided event identifier shall determine whether the EVS Application shall generate an event message"
   :rationale: "Enforces the actual mathematical filtering mechanism to suppress events based on ground configuration"

.. row:: CSV row 381
   :id: ROW_381
   :summary: "Messages Requested Counter"
   :source_id: "EVS4022"
   :description: "When the EVS Application receives a request to generate an event message and that request passes the criteria in EVS4000, if the request-specified event identifier has been registered with an event filter, the EVS Application shall increment the messages requested counter for the request-specified event identifier"
   :rationale: "Tracks how many times an event attempted to fire so the ground knows how many messages were filtered"

.. row:: CSV row 382
   :id: ROW_382
   :summary: "Messages Requested Counter Maximum"
   :source_id: "EVS4023"
   :description: "When the EVS Application receives a request to generate an event message and that request passes the criteria in EVS4000, if the request-specified event identifier has been registered with an event filter, the EVS Application shall cap the messages requested counter to 0xFFFF and prevent the counter's rollover"
   :rationale: "Prevents integer rollover of the tracking counter to prevent loss of information"

.. row:: CSV row 383
   :id: ROW_383
   :summary: ""
   :source_id: ""
   :description: "* Maximum messages requested counter value is configurable"
   :rationale: ""

.. row:: CSV row 384
   :id: ROW_384
   :summary: "Event Log Entry Order"
   :source_id: "EVS4030"
   :description: "When the EVS Application receives a request to generate an event message and that request passes the criteria in EVS4000, the generated event message shall be logged in chronological order, from oldest event to newest event."
   :rationale: "Ensures the event log is a highly reliable timeline of what happened, essential for root cause analysis"

.. row:: CSV row 385
   :id: ROW_385
   :summary: "Event Log Message Format"
   :source_id: "EVS4031"
   :description: "When the EVS Application receives a request to generate an event message and that request passes the criteria in EVS4000, the EVS Application shall store the generated event message in the event log in the long event message format"
   :rationale: "Ensures the log always retains full ASCII text information regardless of the real-time software bus mode"

.. row:: CSV row 386
   :id: ROW_386
   :summary: "Event Log Full"
   :source_id: "EVS4032"
   :description: "When the EVS Application receives a request to generate an event message and that request passes the criteria in EVS4000, if the local event log becomes full, the EVS Application shall:"
   :rationale: "Prevents memory corruption or crashes by governing how the system behaves when memory is full"

.. row:: CSV row 387
   :id: ROW_387
   :summary: ""
   :source_id: ""
   :description: "1) Set \"Event Log Full Flag\" to 'TRUE'"
   :rationale: ""

.. row:: CSV row 388
   :id: ROW_388
   :summary: ""
   :source_id: ""
   :description: "2) Increment \"Event Log Overflow Counter\""
   :rationale: ""

.. row:: CSV row 389
   :id: ROW_389
   :summary: ""
   :source_id: ""
   :description: "3) Depending on the state of \"Event Logging Mode\", either:"
   :rationale: ""

.. row:: CSV row 390
   :id: ROW_390
   :summary: ""
   :source_id: ""
   :description: "    1) the oldest event message logged is overwritten if \"Event Logging Mode\" is 'OVERWRITE' or,"
   :rationale: ""

.. row:: CSV row 391
   :id: ROW_391
   :summary: ""
   :source_id: ""
   :description: "    2) the generated event message is not added to the event log if \"Event Logging Mode\" is 'DISCARD'"
   :rationale: ""

.. row:: CSV row 392
   :id: ROW_392
   :summary: "Increment Event Messages Sent Counter"
   :source_id: "EVS4040"
   :description: "When the EVS Application receives a request to generate an event message and that request passes the criteria in EVS4000, the EVS Application shall increment \"Event Messages Sent Counter\""
   :rationale: "Provides a global metric of how many events the entire system is generating"

.. row:: CSV row 393
   :id: ROW_393
   :summary: "Event Messages Sent Counter Maximum"
   :source_id: "EVS4041"
   :description: "When the EVS Application receives a request to generate an event message and that request passes the criteria in EVS4000, the EVS Application shall cap \"Event Messages Sent Counter\" to 0xFFFF and prevent the counter's rollover"
   :rationale: "Prevents the global sent counter from rolling over and thus losing information"

.. row:: CSV row 394
   :id: ROW_394
   :summary: "Increment Application Messages Sent"
   :source_id: "EVS4042"
   :description: "When the EVS Application receives a request to generate an event message and that request passes the criteria in EVS4000, the EVS Application shall increment the event message sent counter for the requesting application"
   :rationale: "Provides a localized metric of how many events a specific application is generating"

.. row:: CSV row 395
   :id: ROW_395
   :summary: "Application Messages Sent Maximum"
   :source_id: "EVS4043"
   :description: "When the EVS Application receives a request to generate an event message and that request passes the criteria in EVS4000, the EVS Application shall cap the event message sent counter for the requesting application to 0xFFFF and prevent the counter's rollover"
   :rationale: "Prevents the localized app counter from rolling over to 0 and thus losing information"

.. row:: CSV row 396
   :id: ROW_396
   :summary: "Valid Event Output Port"
   :source_id: "EVS4050"
   :description: "To be implemented"
   :rationale: "Ensures text strings are properly formatted for human readability when routed to a physical debug console"

.. row:: CSV row 397
   :id: ROW_397
   :summary: "Message Port Routing"
   :source_id: "EVS4051"
   :description: "To be defined"
   :rationale: "Defines the strict bounds for hardware port routing"

.. row:: CSV row 398
   :id: ROW_398
   :summary: "Suppress Flooding Event Messages"
   :source_id: "EVS4060"
   :description: "When the EVS Application receives a request to generate an event message and that request passes the criteria in EVS4000, if the number of events requested by the application exceeds 32 events per 15 seconds, the EVS Application shall suppress the application's event messages and issue an event message containing the name of the offending application when an application transitions to the squelched state"
   :rationale: "Provides a critical safety feature by automatically cutting off an application that is spamming the bus"

.. row:: CSV row 399
   :id: ROW_399
   :summary: ""
   :source_id: ""
   :description: "* Number of events per time period is configurable"
   :rationale: ""

.. row:: CSV row 400
   :id: ROW_400
   :summary: ""
   :source_id: ""
   :description: "* Time period in seconds is configurable"
   :rationale: ""

.. row:: CSV row 401
   :id: ROW_401
   :summary: "Limited Bursts of Suppressed Messages"
   :source_id: "EVS4061"
   :description: "When the EVS Application receives a request to generate an event message and that request passes the criteria in EVS4000, the EVS Application shall allow limited bursts of event message from an application exceeding the 32 events per 15 seconds"
   :rationale: "Prevents false positives by allowing legitimate, short bursts of events (e.g., during startup)"

.. row:: CSV row 402
   :id: ROW_402
   :summary: ""
   :source_id: ""
   :description: "* Number of event per time period is configurable"
   :rationale: ""

.. row:: CSV row 403
   :id: ROW_403
   :summary: ""
   :source_id: ""
   :description: "* Time period in seconds is configurable"
   :rationale: ""

.. row:: CSV row 404
   :id: ROW_404
   :summary: "Unsuppressing Flooding Event Messages"
   :source_id: "EVS4062"
   :description: "When the EVS Application receives a request to generate an event message and that request passes the criteria in EVS4000, the EVS Application shall automatically resume generating event messages from an application which is no longer flooding"
   :rationale: "Automatically restores an application's event privileges once it stops spamming"

.. row:: CSV row 405
   :id: ROW_405
   :summary: "Increment Squelch Token"
   :source_id: "EVS4063"
   :description: "When the EVS Application receives a request to generate an event message and that request passes the criteria in EVS4000, the EVS Application shall increment the squelched counter for a flooding application when events for that application have been suppressed"
   :rationale: "Tracks how many times an app was suppressed so operators can investigate erratic application behavior"

.. row:: CSV row 406
   :id: ROW_406
   :summary: "Squelch Token Maximum"
   :source_id: "EVS4064"
   :description: "When the EVS Application receives a request to generate an event message and that request passes the criteria in EVS4000, the EVS Application shall cap the squelched events counters to 255 and prevent the counters rollover"
   :rationale: "Maintains an accurate record of extreme flooding events by preventing the squelch counter from rolling over"

.. row:: CSV row 407
   :id: ROW_407
   :summary: ""
   :source_id: ""
   :description: "* Squelched events counter maximum is configurable"
   :rationale: ""

.. row:: CSV row 408
   :id: ROW_408
   :summary: "SB: NOOP Event"
   :source_id: "cSB4000"
   :description: "Upon receipt of a Command, the cFE shall generate a NO-OP event message."
   :rationale: "This command is useful as a general sub-system aliveness test."

.. row:: CSV row 409
   :id: ROW_409
   :summary: "SB: Zero Counters"
   :source_id: "cSB4001"
   :description: "Upon receipt of a Command, the cFE shall set to zero the following counters in housekeeping telemetry:\n\n- Valid command counter\n- Invalid command counter\n- No subscriptions counter\n- Message send error counter\n- Message receive error counter\n- Queue read or write error counter\n- Create Pipe error counter\n- Subscribe error counter\n- Pipe options error counter\n- Duplicate subscriptions counter\n- Get pipe ID by name error counter\n- Delete Pipe error counter\n- Pipe Overflow error counter\n- MsgId-to-pipe limit error counter"
   :rationale: "Providing a command to zero the counters eliminates the need for operators or onboard scripts to keep track of the last value of the counter."

.. row:: CSV row 410
   :id: ROW_410
   :summary: "SB: Statistics Message"
   :source_id: "cSB4002"
   :description: "Upon receipt of a Command, the cFE shall send an SB Message containing the SB statistics."
   :rationale: "Visibility of the SB statistics is essential for FSW diagnostics, testing, and maintenance."

.. row:: CSV row 411
   :id: ROW_411
   :summary: "SB: Save Routing To File"
   :source_id: "cSB4003"
   :description: "Upon receipt of a Command, the cFE shall save the SB routing information to the Command specified file."
   :rationale: "Visibility of the SB routing information is essential for FSW diagnostics, testing, and maintenance."

.. row:: CSV row 412
   :id: ROW_412
   :summary: "SB: Save Routing To File - Default Filename"
   :source_id: "cSB4003.1"
   :description: "If a file is not specified, the cFE shall use the `<PLATFORM_DEFINED>` Filename."
   :rationale: "Want to provide a default in the event that a user does not want to specify one."

.. row:: CSV row 413
   :id: ROW_413
   :summary: "SB: Control Message Route To Pipe"
   :source_id: "cSB4004"
   :description: "Upon receipt of a Command, the cFE shall enable or disable routing the command specified message to the command specified pipe."
   :rationale: "Supports testing and maintenance. In testing, it may be desirable to enable/disable routing a message to a diagnostic application."

.. row:: CSV row 414
   :id: ROW_414
   :summary: "SB: Housekeeping Message"
   :source_id: "cSB4005"
   :description: "Upon receipt of a Message, the cFE shall generate a housekeeping message that includes the following Software Bus items:\n\n- Valid command counter\n- Invalid command counter\n- No subscriptions counter\n- Message send error counter\n- Message receive error counter\n- Queue read or write error counter\n- Create Pipe error counter\n- Subscribe error counter\n- Pipe options error counter\n- Duplicate subscriptions counter\n- Get pipe ID by name error counter\n- Delete Pipe error counter\n- Pipe Overflow error counter\n- MsgId-to-pipe limit error counter\n- Memory pool handle\n- Memory in use (bytes)\n- Unmarked memory"
   :rationale: "Generate housekeeping message for system awareness and management."

.. row:: CSV row 415
   :id: ROW_415
   :summary: "SB: Save Pipe Info To File"
   :source_id: "cSB4007"
   :description: "Upon receipt of a Command, the cFE shall save the Pipe information to the Command-specified file."
   :rationale: "This gives detailed information about each pipe such as owner of the pipe, queue depth and send errors which can be used for diagnostics purposes."

.. row:: CSV row 416
   :id: ROW_416
   :summary: "SB: Save Pipe Info To File - Default Filename"
   :source_id: "cSB4007.1"
   :description: "If a file is not specified, the cFE shall use the `<PLATFORM_DEFINED>` filename."
   :rationale: "Want to provide a default in the event that a user does not want to specify one."

.. row:: CSV row 417
   :id: ROW_417
   :summary: "SB: Save Message Map To File"
   :source_id: "cSB4008"
   :description: "Upon receipt of a Command, the cFE shall save the message map information to the Command-specified file."
   :rationale: "This provides information pertaining to the internals of the SB (Msg ID, and SB Routing table index) which can be used for diagnostic purposes."

.. row:: CSV row 418
   :id: ROW_418
   :summary: "SB: Save Message Map To File - Default Filename"
   :source_id: "cSB4008.1"
   :description: "If a file is not specified, the cFE shall use the `<PLATFORM_DEFINED>` filename."
   :rationale: "Want to provide a default in the event that a user does not want to specify one."

.. row:: CSV row 419
   :id: ROW_419
   :summary: "SB: Valid Command Counter"
   :source_id: "cSB4009"
   :description: "Upon receipt of a valid Command, the cFE shall increment a valid Command counter."
   :rationale: "The ground needs the capability to verify that the command was received and accepted by the cFE."

.. row:: CSV row 420
   :id: ROW_420
   :summary: "SB: Invalid Command Counter"
   :source_id: "cSB4010"
   :description: "Upon receipt of an invalid Command, the cFE shall increment the invalid Command counter and generate an event message."
   :rationale: "The ground needs an indicator if a command is rejected by the cFE."

.. row:: CSV row 421
   :id: ROW_421
   :summary: "SB: Enable Subscription Reporting"
   :source_id: "cSB4011"
   :description: "Upon receipt of a Message, the cFE shall enable generation of a message when a subscription is received."
   :rationale: "Subscription reporting intended for use by software bus network class of applications."

.. row:: CSV row 422
   :id: ROW_422
   :summary: "SB: Disable Subscription Reporting"
   :source_id: "cSB4012"
   :description: "Upon receipt of a Message, the cFE shall disable generation of a message when a subscription is received."
   :rationale: "Subscription reporting intended for use by software bus network class of applications."

.. row:: CSV row 423
   :id: ROW_423
   :summary: "SB: Send Previous Subscriptions"
   :source_id: "cSB4013"
   :description: "Upon receipt of a Message, the cFE shall generate messages for current subscriptions."
   :rationale: "Subscription reporting intended for use by software bus network class of applications."

.. row:: CSV row 424
   :id: ROW_424
   :summary: "SB: Create Pipe"
   :source_id: "cSB4301"
   :description: "Upon receipt of a Request to create a Pipe, the cFE shall create a Pipe with the Request-specified Pipe Depth and the Request-specified name."
   :rationale: "Run time creation of Pipes supports the cFE goals of easy Application integration and system reconfiguration."

.. row:: CSV row 425
   :id: ROW_425
   :summary: "SB: Create Pipe - Error Counter"
   :source_id: "cSB4301.1"
   :description: "If the Request to create a Pipe fails (e.g., invalid arguments, the maximum number of Pipes has been reached, or the underlying queue cannot be created), the cFE shall increment the Create Pipe error counter and issue an event message."
   :rationale: "Provides operators visibility into failed pipe creation attempts."

.. row:: CSV row 426
   :id: ROW_426
   :summary: "SB: Delete Pipe"
   :source_id: "cSB4302"
   :description: "Upon receipt of a Request to delete a Pipe, the cFE shall Unsubscribe all messages to the Request-specified Pipe, then remove the Pipe from the Routing Information."
   :rationale: "An Application must be capable of freeing its own resources."

.. row:: CSV row 427
   :id: ROW_427
   :summary: "SB: Delete Pipe - Error Counter"
   :source_id: "cSB4302.1"
   :description: "If the Request to delete a Pipe fails validation (e.g., an invalid Pipe ID, or the requestor is not the owner of the Pipe), the cFE shall increment the Delete Pipe error counter and issue an event message."
   :rationale: "Provides operators visibility into failed pipe deletion attempts and keeps them distinct from create pipe errors."

.. row:: CSV row 428
   :id: ROW_428
   :summary: "SB: Subscribe To Message"
   :source_id: "cSB4303"
   :description: "Upon receipt of a Request to Subscribe to an SB message, the cFE shall establish a route using the Request-specified Message ID, the Request-specified Pipe ID, the Request-specified MsgId-to-Pipe limit and the Request-specified QoS."
   :rationale: "Run time subscription supports the cFE goals of easy system integration and run time reconfigurations."

.. row:: CSV row 429
   :id: ROW_429
   :summary: "SB: Subscribe To Message - Duplicate"
   :source_id: "cSB4303.1"
   :description: "If the Subscription is a duplicate of a previous subscription, the cFE shall issue an event message and increment the Duplicate Subscriptions counter."
   :rationale: "Duplicate subscriptions are still a success, however, want to notify the ground."

.. row:: CSV row 430
   :id: ROW_430
   :summary: "SB: Subscribe To Message - Error Counter"
   :source_id: "cSB4303.2"
   :description: "If the Request to Subscribe to an SB Message fails (e.g., an invalid Pipe ID, an invalid caller, an invalid argument, or the maximum number of messages or destinations has been reached), the cFE shall increment the Subscribe error counter and issue an event message."
   :rationale: "Provides operators visibility into failed subscription attempts."

.. row:: CSV row 431
   :id: ROW_431
   :summary: "SB: Unsubscribe To Message"
   :source_id: "cSB4304"
   :description: "Upon receipt of a Request to Unsubscribe to an SB Message, the cFE shall remove the route corresponding to the Request-specified Message Id and the Request-specified Pipe Id from the Routing Information."
   :rationale: "Allow an Application to dynamically change what Messages it receives. Since the ground can manipulate the state of the routing, it is not considered an error if the Message is not currently being subscribed to when an unsubscribe request is made."

.. row:: CSV row 432
   :id: ROW_432
   :summary: "SB: Send Message"
   :source_id: "cSB4305"
   :description: "Upon receipt of a Request to send an SB Message, the cFE shall route the SB Message to the Pipes of all Applications that have Subscribed to the SB Message."
   :rationale: "This form of message passing, supports one-to-one, one-to-many, and many-to-one (all desired by branch members) in a flexible, low overhead manner.  It has been common for telemetry packets to be sent to many destinations, such as a real-time telemetry."

.. row:: CSV row 433
   :id: ROW_433
   :summary: "SB: Send Message - Message ID To Pipe Limit"
   :source_id: "cSB4305.1"
   :description: "The cFE shall limit the number of messages of a particular Message ID that can be sent to an Application's Pipe."
   :rationale: "Prevent an errant application from monopolizing a Software Bus Pipe. This feature was part of the heritage software bus and was found to be a useful diagnostic feature.  When subscribing to a packet, an Application can specify a limit on the number of Messages for a particular Message ID that can be in the Pipe at one time. The term used for this is MsgId-to-Pipe Limit.\n"

.. row:: CSV row 434
   :id: ROW_434
   :summary: "SB: Send Message - Queue Write Error"
   :source_id: "cSB4305.2"
   :description: "If routing a Message to an Application's Pipe results in a queue write error, the cFE shall increment the Queue read or write error counter and issue an event message."
   :rationale: "Provides operators visibility into internal queue write failures during message send."

.. row:: CSV row 435
   :id: ROW_435
   :summary: "SB: Send Message - Pipe Overflow"
   :source_id: "cSB4305.3"
   :description: "If routing a Message to an Application's Pipe results in a Pipe Overflow, the cFE shall abort the send to that pipe, issue an event, increment the Pipe Overflow error counter, and continue sending to the remaining pipes."
   :rationale: "The ground needs to know if a message cannot be routed to its destination. A Pipe Overflow occurs when the SB attempts to write to a Pipe that is completely full of SB messages. The number of messages a Pipe is capable of storing is defined by a platform configuration parameter."

.. row:: CSV row 436
   :id: ROW_436
   :summary: "SB: Send Message - Exceed Message ID To Pipe Limit"
   :source_id: "cSB4305.4"
   :description: "If routing a Message to an Application's Pipe would exceed the MsgId-to-Pipe Limit, the cFE shall abort the send to that pipe, issue an event, increment the MsgId-to-pipe limit error counter, and continue sending to the remaining pipes."
   :rationale: "The ground needs to know if a message cannot be routed to its destination. The MsgId-to-Pipe Limit is exceeded when the SB attempts to write to a Pipe that contains the maximum number of messages of a particular Message Id."

.. row:: CSV row 437
   :id: ROW_437
   :summary: "SB: Send Message - No Subscribers"
   :source_id: "cSB4305.5"
   :description: "Upon receipt of a Request to send a Message, if no Applications have subscribed to the Message, the cFE shall increment the No Subscriber's Counter and send an event that displays the Message ID."
   :rationale: "A single counter is enough to notify operators that there are no receivers for a packet that is being sent. The ‘no subscribers’ event is completely filtered by default. The ground can unfilter the ‘no subscribers’ event to get more information about the message. It is not considered an error if no Applications have subscribed because of the dynamic environment supported by the cFE. In addition, during initialization of a multi-processor system, this can easily occur.\n"

.. row:: CSV row 438
   :id: ROW_438
   :summary: "SB: Send Message - Max Size"
   :source_id: "cSB4305.6"
   :description: "If the SB Message is greater than the `<MISSION_DEFINED>` maximum message size then the cFE shall not send the message, issue an event message and increment the message send error counter."
   :rationale: "The cFE should not make any assumptions about why the message was too big and just not send it."

.. row:: CSV row 439
   :id: ROW_439
   :summary: "SB: Receive Message No Timeout"
   :source_id: "cSB4306"
   :description: "Upon receipt of a Request to receive a SB Message from a Pipe without a timeout, the cFE shall remove the next SB Message from the Pipe and provide the message to the Application."
   :rationale: "Applications need a mechanism to retrieve the SB Message they have subscribed to receive. A receive Request without a suspension timeout provides a non-blocking method of retrieving SB messages. Receives are performed on a Pipe basis not on a SB Message basis. The heritage SB Pipe-based receives have served us well. A message-based receive would add extra complexity without any real benefit."

.. row:: CSV row 440
   :id: ROW_440
   :summary: "SB: Receive Message - Bad Argument"
   :source_id: "cSB4306.1"
   :description: "If a Request to receive an SB Message from a Pipe is made with an invalid argument, the cFE shall increment the Message receive error counter and issue an event message. This applies to all receive modes (see cSB4306, cSB4307, and cSB4308)."
   :rationale: "Provides operators visibility into invalid receive requests."

.. row:: CSV row 441
   :id: ROW_441
   :summary: "SB: Receive Message - Queue Read Error"
   :source_id: "cSB4306.2"
   :description: "If a Request to receive an SB Message from a Pipe results in a queue read error, the cFE shall increment the Queue read or write error counter and issue an event message. This applies to all receive modes (see cSB4306, cSB4307, and cSB4308)."
   :rationale: "Provides operators visibility into internal queue read failures during message receive."

.. row:: CSV row 442
   :id: ROW_442
   :summary: "SB: Receive Message With Timeout"
   :source_id: "cSB4307"
   :description: "Upon receipt of a Request to receive a SB Message from a Pipe with a pending timeout, the cFE shall suspend execution of the Application until a SB Message is present on the Pipe or the timeout has expired."
   :rationale: "A receive Request with a suspension timeout provides a blocking method of retrieving SB messages. This is useful for data driven Applications and has been used on all heritage missions with a SB. The timeout is useful for fault recovery for Applications that always expect data to arrive or to allow periodic processing for Applications that are not purely data driven. If a SB Message is queued on the Pipe then the SB Message will be provided to the Application and the Application’s execution will not be suspended. Tasks that process telemetry packets often receive many types of packets from different sources.  There should be a mechanism that allows a task to wait for many different types of messages simultaneously.  Heritage implementations of SB do this by directing the messages into one queue (or several queues, to implement priority levels).\n"

.. row:: CSV row 443
   :id: ROW_443
   :summary: "SB: Receive Message Infinite Timeout"
   :source_id: "cSB4308"
   :description: "Upon receipt of a Request to receive a SB Message from a Pipe with an infinite timeout, the cFE shall suspend execution of the Application until a SB Message is present on the Pipe."
   :rationale: "This mode of receiving has been the most commonly used mode on the heritage SB."

.. row:: CSV row 444
   :id: ROW_444
   :summary: "SB: Get Message ID"
   :source_id: "cSB4311"
   :description: "Upon receipt of a Request, the cFE shall provide the message ID of the requested message."
   :rationale: "Message management utility."

.. row:: CSV row 445
   :id: ROW_445
   :summary: "SB: Set Message ID"
   :source_id: "cSB4312"
   :description: "Upon receipt of a Request, the cFE shall set the received message with the received message ID."
   :rationale: "Message management utility."

.. row:: CSV row 446
   :id: ROW_446
   :summary: "SB: Get Message String"
   :source_id: "cSB4313"
   :description: "Upon receipt of a Request, the cFE shall provide the requested string from the requested message."
   :rationale: "Message management utility."

.. row:: CSV row 447
   :id: ROW_447
   :summary: "SB: Set Message String"
   :source_id: "cSB4314"
   :description: "Upon receipt of a Request, the cFE shall set the requested message with the requested string."
   :rationale: "Message management utility."

.. row:: CSV row 448
   :id: ROW_448
   :summary: "SB: Initialize Message"
   :source_id: "cSB4315"
   :description: "Upon receipt of a Request, the cFE shall initialize the requested message with the requested message ID and length."
   :rationale: "Message management utility."

.. row:: CSV row 449
   :id: ROW_449
   :summary: "SB: Get User Data Pointer"
   :source_id: "cSB4316"
   :description: "Upon receipt of a Request, the cFE shall provide a pointer to the user data of the requested message."
   :rationale: "Message management utility."

.. row:: CSV row 450
   :id: ROW_450
   :summary: "SB: Get User Data Length"
   :source_id: "cSB4317"
   :description: "Upon receipt of a Request, the cFE shall provide the user data length of the requested message."
   :rationale: "Message management utility."

.. row:: CSV row 451
   :id: ROW_451
   :summary: "SB: Set User Data Length"
   :source_id: "cSB4318"
   :description: "Upon receipt of a Request, the cFE shall set the requested message with the requested user data length."
   :rationale: "Message management utility."

.. row:: CSV row 452
   :id: ROW_452
   :summary: "SB: Get Total Message Length"
   :source_id: "cSB4319"
   :description: "Upon receipt of a Request, the cFE shall provide the total message length of the requested message."
   :rationale: "Message management utility."

.. row:: CSV row 453
   :id: ROW_453
   :summary: "SB: Set Total Message Length"
   :source_id: "cSB4320"
   :description: "Upon receipt of a Request, the cFE shall set the requested message with the requested total message length."
   :rationale: "Message management utility."

.. row:: CSV row 454
   :id: ROW_454
   :summary: "SB: Get Message Time"
   :source_id: "cSB4321"
   :description: "Upon receipt of a Request, the cFE shall provide the time from the requested message."
   :rationale: "Message management utility."

.. row:: CSV row 455
   :id: ROW_455
   :summary: "SB: Set Message Time"
   :source_id: "cSB4322"
   :description: "Upon receipt of a Request, the cFE shall set the requested message with the requested time."
   :rationale: "Message management utility."

.. row:: CSV row 456
   :id: ROW_456
   :summary: "SB: Time Stamp Message"
   :source_id: "cSB4323"
   :description: "Upon receipt of a Request, the cFE shall set the requested message with the current time."
   :rationale: "Message management utility."

.. row:: CSV row 457
   :id: ROW_457
   :summary: "SB: Get Command Code"
   :source_id: "cSB4324"
   :description: "Upon receipt of a Request, the cFE shall provide the command code from the requested message."
   :rationale: "Message management utility."

.. row:: CSV row 458
   :id: ROW_458
   :summary: "SB: Set Command Code"
   :source_id: "cSB4325"
   :description: "Upon receipt of a Request, the cFE shall set the requested message with the requested command code."
   :rationale: "Message management utility."

.. row:: CSV row 459
   :id: ROW_459
   :summary: "SB: Generate Checksum"
   :source_id: "cSB4327"
   :description: "Upon receipt of a Request, the cFE shall set the requested message with the current checksum."
   :rationale: "Message management utility."

.. row:: CSV row 460
   :id: ROW_460
   :summary: "SB: Validate Checksum"
   :source_id: "cSB4328"
   :description: "Upon receipt of a Request, the cFE shall provide the checksum validation result of the requested message."
   :rationale: "Message management utility."

.. row:: CSV row 461
   :id: ROW_461
   :summary: "SB: Set Pipe Options"
   :source_id: "cSB4329"
   :description: "Upon receipt of a Request, the cFE shall set the requested pipe with the requested options."
   :rationale: "Pipe management utility."

.. row:: CSV row 462
   :id: ROW_462
   :summary: "SB: Set Pipe Options - Error Counter"
   :source_id: "cSB4329.1"
   :description: "If the Request to set pipe options fails (e.g., an invalid Pipe ID, or the requestor is not the owner of the Pipe), the cFE shall increment the Pipe options error counter and issue an event message."
   :rationale: "Provides operators visibility into failed set-pipe-options requests."

.. row:: CSV row 463
   :id: ROW_463
   :summary: "SB: Get Pipe Options"
   :source_id: "cSB4330"
   :description: "Upon receipt of a Request, the cFE shall provide the pipe options of the requested pipe."
   :rationale: "Pipe management utility."

.. row:: CSV row 464
   :id: ROW_464
   :summary: "SB: Get Pipe Options - Error Counter"
   :source_id: "cSB4330.1"
   :description: "If the Request to get pipe options fails (e.g., an invalid Pipe ID, or a null output pointer), the cFE shall increment the Pipe options error counter and issue an event message."
   :rationale: "Provides operators visibility into failed get-pipe-options requests."

.. row:: CSV row 465
   :id: ROW_465
   :summary: "SB: Subscribe To Local Message"
   :source_id: "cSB4331"
   :description: "Upon receipt of a Request, the cFE shall establish a route for a requested local message ID on the requested pipe using the '<MISSION_DEFINED>' default quality of service."
   :rationale: "Subscription management, where subscription is to a message local to this cFE instance.  Typically used by software bus network applications."

.. row:: CSV row 466
   :id: ROW_466
   :summary: "SB: Subscribe to Message With Defaults"
   :source_id: "cSB4332"
   :description: "Upon receipt of a Request, the cFE shall establish a route for the requested message ID on the requested pipe, using the '<MISSION_DEFINED>' default quality of service and message limit."
   :rationale: "Subscription management."

.. row:: CSV row 467
   :id: ROW_467
   :summary: "SB: Unsubscribe To Local Message"
   :source_id: "cSB4333"
   :description: "Upon receipt of a Request, the cFE shall remove the route for the requested local message ID on the requested pipe."
   :rationale: "Subscription management, where unsubscribe is to a message local to this cFE instance. Typically used by software bus network applications."

.. row:: CSV row 468
   :id: ROW_468
   :summary: "SB: Pass Message"
   :source_id: "cSB4334"
   :description: "Upon receipt of a Request, the cFE shall route the requested message to all subscribed pipes without updating the sequence count."
   :rationale: "Message publication capability without modifying the message."

.. row:: CSV row 469
   :id: ROW_469
   :summary: "SB: Compare Message ID"
   :source_id: "cSB4335"
   :description: "Upon receipt of a Request, the cFE shall provide the result of comparing the requested message IDs as equal or not equal."
   :rationale: "Message management utility."

.. row:: CSV row 470
   :id: ROW_470
   :summary: "SB: Message ID to Integer"
   :source_id: "cSB4336"
   :description: "Upon receipt of a Request, the cFE shall provide the integer conversion of the requested message ID."
   :rationale: "Message management utility."

.. row:: CSV row 471
   :id: ROW_471
   :summary: "SB: Integer to Message ID"
   :source_id: "cSB4337"
   :description: "Upon receipt of a Request, the cFE shall provide the message ID conversion of the provided integer."
   :rationale: "Message management utility."

.. row:: CSV row 472
   :id: ROW_472
   :summary: "SB: Get Pipe Name"
   :source_id: "cSB4338"
   :description: "Upon receipt of a Request, the cFE shall provide the pipe name given the requested pipe ID."
   :rationale: "Pipe management utility."

.. row:: CSV row 473
   :id: ROW_473
   :summary: "SB: Get Pipe ID By Name"
   :source_id: "cSB4339"
   :description: "Upon receipt of a Request, the cFE shall provide the pipe ID for the requested pipe name."
   :rationale: "Pipe management utility."

.. row:: CSV row 474
   :id: ROW_474
   :summary: "SB: Get Pipe ID By Name - Error Counter"
   :source_id: "cSB4339.1"
   :description: "If the Request to get a pipe ID by name fails (e.g., null arguments, or the requested name is not found), the cFE shall increment the Get Pipe ID By Name error counter and issue an event message."
   :rationale: "Provides operators visibility into failed get-pipe-ID-by-name requests."

.. row:: CSV row 475
   :id: ROW_475
   :summary: "SB: Zero Copy Get Pointer"
   :source_id: "cSB4340"
   :description: "Upon receipt of a Request, the cFE shall provide a pointer to support routing a zero copy message."
   :rationale: "Zero copy message passing support for reduced overhead at the cost of additional pointer management."

.. row:: CSV row 476
   :id: ROW_476
   :summary: "SB: Zero Copy Release Pointer"
   :source_id: "cSB4341"
   :description: "Upon receipt of a Request, the cFE shall release the requested zero copy pointer."
   :rationale: "Zero copy message passing support for reduced overhead at the cost of additional pointer management."

.. row:: CSV row 477
   :id: ROW_477
   :summary: "SB: Zero Copy Send Message"
   :source_id: "cSB4342"
   :description: "Upon receipt of a Request, the cFE shall route the requested zero copy message to all subscribed pipes."
   :rationale: "Zero copy message passing support for reduced overhead at the cost of additional pointer management."

.. row:: CSV row 478
   :id: ROW_478
   :summary: "SB: Zero Copy Pass Message"
   :source_id: "cSB4343"
   :description: "Upon receipt of a Request, the cFE shall route the requested zero copy message to all subscribed pipes without updating the message sequence counter."
   :rationale: "Zero copy message passing support for reduced overhead at the cost of additional pointer management."

.. row:: CSV row 479
   :id: ROW_479
   :summary: "SB: Get Packet Type"
   :source_id: "cSB4344"
   :description: "Upon receipt of a Request, the cFE shall provide the message packet type."
   :rationale: "Provides abstraction for apps to get the packet type (command or telemetry)."

.. row:: CSV row 480
   :id: ROW_480
   :summary: "SB: Validate Message ID"
   :source_id: "cSB4345"
   :description: "Upon receipt of a Request, the cFE shall provide the validation status of the message ID."
   :rationale: "Provides abstraction for apps to validate a message ID."

.. row:: CSV row 481
   :id: ROW_481
   :summary: "SB: Set Packet Type"
   :source_id: "cSB4346"
   :description: "Upon receipt of a Request, the cFE shall set the message packet type."
   :rationale: "Provides abstraction for apps to set the packet type (command or telemetry)."

.. row:: CSV row 482
   :id: ROW_482
   :summary: "SB: Get Header Field"
   :source_id: "cSB4347"
   :description: "Upon receipt of a Request, the cFE shall provide the requested message header field."
   :rationale: "Provides abstraction for apps to get implementation defined header fields."

.. row:: CSV row 483
   :id: ROW_483
   :summary: "SB: Set Header Field"
   :source_id: "cSB4348"
   :description: "Upon receipt of a Request, the cFE shall set the requested message header field."
   :rationale: "Provides abstraction for apps to set implementation defined header fields."

.. row:: CSV row 484
   :id: ROW_484
   :summary: "SB: Get Sequence Count"
   :source_id: "cSB4349"
   :description: "Upon receipt of a Request, the cFE shall provide the message sequence count."
   :rationale: "Provides abstraction for apps to get the message sequence count."

.. row:: CSV row 485
   :id: ROW_485
   :summary: "SB: Set Sequence Count"
   :source_id: "cSB4350"
   :description: "Upon receipt of a Request, the cFE shall set the message sequence count."
   :rationale: "Provides abstraction for apps to set the message sequence count."

.. row:: CSV row 486
   :id: ROW_486
   :summary: "SB: Get Next Sequence Count"
   :source_id: "cSB4351"
   :description: "Upon receipt of a Request, the cFE shall provide the next message sequence count."
   :rationale: "Provides abstraction for apps to get the next message sequence count value such that rollovers are handled based on the implemented field size."

.. row:: CSV row 487
   :id: ROW_487
   :summary: "SB: Get Type From MsgId"
   :source_id: "cSB4352"
   :description: "Upon receipt of a Request, the cFE shall provide the message type associated with the requested message ID."
   :rationale: "Provides abstraction for apps to get the message type given only the message ID.  Supports a variety of implementations allowing for efficient message ID use (supports bit, range, table, or other logic)."

.. row:: CSV row 488
   :id: ROW_488
   :summary: "SB: Initialize Routing On Power On Reset"
   :source_id: "cSB4500"
   :description: "Upon a Power-on Reset the cFE shall initialize the Routing Information and clear all error counters."
   :rationale: "The cFE must initialize to a known state."

.. row:: CSV row 489
   :id: ROW_489
   :summary: "SB: Initialize Routing On Processor Reset"
   :source_id: "cSB4501"
   :description: "Upon a Processor Reset the cFE shall initialize the Routing Information and clear all error counters."
   :rationale: "The cFE must initialize to a known state."

.. row:: CSV row 490
   :id: ROW_490
   :summary: "TBL: Load Inactive Table From File"
   :source_id: "cTBL6000"
   :description: "Upon receipt of Command the cFE shall load an Inactive Table Image with the contents of the Command specified File."
   :rationale: "Loading from a file allows for multiple versions of a table to be stored on board and loaded to the active table when appropriate. The file header will identify the Table that the file contents are for."

.. row:: CSV row 491
   :id: ROW_491
   :summary: "TBL: Load Inactive Table From File - Partial Load"
   :source_id: "cTBL6000.1"
   :description: "If the Command specified file contains only a portion of the Table, the cFE shall first load an Inactive Table Image with the contents of the Active Table Image and then load the contents of the Command specified File."
   :rationale: "A Partial Table load capability is useful when dealing with large Tables.  It helps to ensure that additional parameters are not unintentionally modified, reduces command time required to perform a Table update and is a feature that has been used on previous missions."

.. row:: CSV row 492
   :id: ROW_492
   :summary: "TBL: Load Inactive Table From File - Greater Than Max Size"
   :source_id: "cTBL6000.2"
   :description: "If the number of data bytes contained in the file is greater than the maximum size of the table, the load shall be aborted and an event message shall be generated."
   :rationale: "This is a sanity check to make sure that the ground generated table load does not include more data than a table can handle."

.. row:: CSV row 493
   :id: ROW_493
   :summary: "TBL: Load Inactive Table From File - Header Size Mismatch"
   :source_id: "cTBL6000.3"
   :description: "If the number of bytes specified in the file's header is not equal to the number of data bytes contained in the file, the load shall be aborted and an event message be generated."
   :rationale: "This is another sanity check to make sure that the number of bytes specified in the file header is equal to the number of data bytes in the file."

.. row:: CSV row 494
   :id: ROW_494
   :summary: "TBL: Load Inactive Table From File - Multiple Partial Loads"
   :source_id: "cTBL6000.4"
   :description: "The Inactive Table Image shall only be loaded with the contents of the Active Table if the Inactive Table Image has not been initialized."
   :rationale: "Want to be able to perform successive partial table loads.  The first partial load of a table requires that the inactive table image be initialized with the active table image (see cTBL6000.2).  Any subsequent loads should be made with the existing contents of the Inactive Buffer."

.. row:: CSV row 495
   :id: ROW_495
   :summary: "TBL: Load Inactive Table From File - Dump Only"
   :source_id: "cTBL6000.5"
   :description: "If the specified table is defined as Dump Only then the command shall be rejected and an event message be generated."
   :rationale: "Dump only tables can’t be loaded."

.. row:: CSV row 496
   :id: ROW_496
   :summary: "TBL: Dump To File"
   :source_id: "cTBL6001"
   :description: "Upon receipt of Command the cFE shall dump the Command specified Active or Inactive Table contents to a Command specified File."
   :rationale: "Dumping the contents of a table to a file simplifies the telemetering of Table contents.  The file transfer protocol between the ground and the spacecraft is capable of handling variable sized files.  The telemetering of Table contents directly to ground."

.. row:: CSV row 497
   :id: ROW_497
   :summary: "TBL: Validate"
   :source_id: "cTBL6002"
   :description: "Upon receipt of Command the cFE shall determine the validity of the contents of either the Active or Inactive Table Image of the Command specified Table."
   :rationale: "Operations needs to verify the contents of an Inactive Table before committing it. Similarly, operations personnel may need to re-validate or identify the contents of an Active Table."

.. row:: CSV row 498
   :id: ROW_498
   :summary: "TBL: Validate - Compute Data Integrity Check Value"
   :source_id: "cTBL6002.1"
   :description: "The cFE shall compute a Data Integrity Check Value on the contents of either the Active or Inactive Table Image of the Command specified Table and report the result in telemetry."
   :rationale: "A Data Integrity Check Value can provide a quick method of validating the proper contents of a Table without performing a Table Dump and Comparison."

.. row:: CSV row 499
   :id: ROW_499
   :summary: "TBL: Validate - App Content"
   :source_id: "cTBL6002.2"
   :description: "The cFE shall Request an Application to validate the contents of either the Active or Inactive Table Image of the Command specified Table and report the result in telemetry."
   :rationale: "A Table Validation function provided by the Application can verify that the data content of a Table is reasonable."

.. row:: CSV row 500
   :id: ROW_500
   :summary: "TBL: Activate"
   :source_id: "cTBL6003"
   :description: "Upon receipt of Command the cFE shall make an Inactive Table Image of the Command specified Table the Active Table Image."
   :rationale: "A Commit Command is useful by allowing modifications and the verification of those modifications to be accomplished in the background while an Application continues to use its previous Table data.  Then, upon Command, the new Table data is made Active."

.. row:: CSV row 501
   :id: ROW_501
   :summary: "TBL: Activate - Validate"
   :source_id: "cTBL6003.1"
   :description: "The cFE shall reject an activate table command for a table that has a validation function but has not been validated."
   :rationale: "Validation functions are there for a reason so want to prevent loading invalid tables.  Inactive buffer retains the data so that the ground can dump the contents to see why the validation failed."

.. row:: CSV row 502
   :id: ROW_502
   :summary: "TBL: Activate - Validate - Failure"
   :source_id: "cTBL6003.1.1"
   :description: "If the Inactive Table Image fails validation, the Inactive Table Image shall not be loaded into the Active Table Image."
   :rationale: "Prevent loading of an invalid table. Note that the Inactive Table still contains the table image so that the ground can dump it."

.. row:: CSV row 503
   :id: ROW_503
   :summary: "TBL: Activate - Validate - No Validation Function"
   :source_id: "cTBL6003.1.2"
   :description: "If a Table Validation Function does not exist for the specified Table, the Table shall be considered valid."
   :rationale: "If there is no validation function, assume the table has good data in it (no way to check otherwise)."

.. row:: CSV row 504
   :id: ROW_504
   :summary: "TBL: Write Table Registry To File"
   :source_id: "cTBL6005"
   :description: "Upon receipt of Command the cFE shall write the contents of the Table Registry to a file."
   :rationale: "The Table Registry will provide a list of the Tables currently registered, their attributes (double or single-buffered, dump-only, etc), a history of what files were last loaded into the Active Table Images, what time the load occurred and whether the image has been modified via Partial Table Load."

.. row:: CSV row 505
   :id: ROW_505
   :summary: "TBL: Write Table Registry To File - Default File Name"
   :source_id: "cTBL6005.1"
   :description: "If a file is not specified, the cFE shall use the `<PLATFORM_DEFINED>` filename."
   :rationale: "Want to provide a default in the event that a user does not want to specify one."

.. row:: CSV row 506
   :id: ROW_506
   :summary: "TBL: Table Registry Message"
   :source_id: "cTBL6006"
   :description: "Upon receipt of Command the cFE shall telemeter the contents of the Table Registry associated with a Command specified Table."
   :rationale: "Operations personnel may wish to see the attributes (double or single-buffered, dump-only, etc), a history of what file(s) was/were last loaded into the Active Table Image, what time the load(s) occurred, etc."

.. row:: CSV row 507
   :id: ROW_507
   :summary: "TBL: NOOP Event"
   :source_id: "cTBL6007"
   :description: "Upon receipt of Command the cFE shall generate a NO-OP event message."
   :rationale: "This command is useful as a general sub-system aliveness test."

.. row:: CSV row 508
   :id: ROW_508
   :summary: "TBL: Zero Counters"
   :source_id: "cTBL6008"
   :description: "Upon receipt of Command the cFE shall set the following counters reported in telemetry to zero:\n\n- Valid Command Counter\n- Invalid Command Counter\n- Number of Validation Requests\n- Number of successful Table Validations\n- Number of Unsuccessful Validations\n- Number of Completed Validations"
   :rationale: "This command is a common feature in heritage sub-system software design."

.. row:: CSV row 509
   :id: ROW_509
   :summary: "TBL: Valid Command Counter"
   :source_id: "cTBL6009"
   :description: "Upon receipt of valid command, the cFE shall increment the valid command counter."
   :rationale: "The ground needs the capability to verify that the command was received and accepted by the cFE.  Details of valid commands are documented in the cFE User's Guide."

.. row:: CSV row 510
   :id: ROW_510
   :summary: "TBL: Invalid Command Counter"
   :source_id: "cTBL6010"
   :description: "Upon receipt of an invalid command, the cFE shall in increment the invalid command counter."
   :rationale: "The ground needs an indicator if a command is rejected by the cFE. Details of what makes a command invalid are documented in the cFE User's Guide."

.. row:: CSV row 511
   :id: ROW_511
   :summary: "TBL: Housekeeping Message"
   :source_id: "cTBL6011"
   :description: "Upon receipt of a Message, the cFE shall generate a housekeeping message that includes the following Table Services items:\n\n- Valid Command Counter\n- Invalid Command Counter\n- Number of Tables Currently Registered\n- Table Identifier of Last Table Modified\n- Time of Last Table Modification\n- Source Filename of Last Table Load\n- Destination Filename of Last Table Dump\n- Table Identifier of Commanded Data Integrity Check\n- Commanded Data Integrity Check Value\n- Commanded Table Verification Function Result\n- Number of unused Shared Buffers\n- Table Name of Last Table Load"
   :rationale: "Generate housekeeping message for system awareness and management."

.. row:: CSV row 512
   :id: ROW_512
   :summary: "TBL: Abort Load"
   :source_id: "cTBL6012"
   :description: "Upon receipt of Command the cFE shall abort the loading of the specified Table."
   :rationale: "The ground needs a way to clear the inactive buffer of all loads in the event, for example, that erroneous values were loaded to the table by the ground. Note that once a table is activated, it cannot be aborted (significant for double-buffer tables)."

.. row:: CSV row 513
   :id: ROW_513
   :summary: "TBL: Abort Load - Release Shared Buffer"
   :source_id: "cTBL6012.1"
   :description: "If the Table buffering characteristics for the specified Table indicate that it is a Single-buffered Table, then the allocated shared buffer shall be released."
   :rationale: "The shared buffer being used for this table load should be placed back into the pool of available shared buffers."

.. row:: CSV row 514
   :id: ROW_514
   :summary: "TBL: Abort Load - Mark Inactive Buffer Uninitialized"
   :source_id: "cTBL6012.2"
   :description: "If the Table buffering characteristics for the specified Table indicate that it is a Double-buffered table, then the inactive buffer shall be marked as uninitialized."
   :rationale: "Need to make sure that the table image gets re-initialized with the contents of the active buffer prior to a subsequent load after an abort command is sent (see cTBL6000.4)"

.. row:: CSV row 515
   :id: ROW_515
   :summary: "TBL: Abort Load - No Loads Pending"
   :source_id: "cTBL6012.3"
   :description: "The Table Registry shall indicate that there are no loads pending for the specified Table."
   :rationale: "Maintain current table status in table registry."

.. row:: CSV row 516
   :id: ROW_516
   :summary: "TBL: Delete CDS"
   :source_id: "cTBL6013"
   :description: "Upon receipt of a Command the cFE shall delete the requested table CDS data."
   :rationale: "CDS management for a table no longer in use."

.. row:: CSV row 517
   :id: ROW_517
   :summary: "TBL: Delete CDS - Table In Use"
   :source_id: "cTBL6013.1"
   :description: "If the specified Table is in use the command shall be rejected and an event message generated."
   :rationale: "Reject if table is in use."

.. row:: CSV row 518
   :id: ROW_518
   :summary: "TBL: Delete CDS - Not Critical Table"
   :source_id: "cTBL6013.2"
   :description: "If the specified table is not a critical table, the command shall be rejected and an event message generated."
   :rationale: "Reject when not a critical table."

.. row:: CSV row 519
   :id: ROW_519
   :summary: "TBL: Delete CDS - Already Deleted"
   :source_id: "cTBL6013.3"
   :description: "If the specified Table CDS has already been deleted the command shall be rejected and an event message generated."
   :rationale: "Reject if table CDS has already been deleted."

.. row:: CSV row 520
   :id: ROW_520
   :summary: "TBL: Create"
   :source_id: "cTBL6300"
   :description: "Upon receipt of Request, the cFE shall create a zero filled Table Image with the Request specified name, size, buffering characteristics (single or double-buffer), dump-only characteristics, criticality and Table Validation Function address."
   :rationale: "Supports the cFE's dynamic Application model. Tables will be able to be either single or double-buffered.  Double buffering will allow instantaneous updates from the Application's point of view and will be useful for interrupt service routines, etc.  However, double buffering will consume more memory resources.  The Table Validation Function is optionally provided by the Application and is called when a Command to Validate the table is made. Note that a zero filled image will not be created if the Application specifies an address for the dump-only table (see cTBL6300.1)."

.. row:: CSV row 521
   :id: ROW_521
   :summary: "TBL: Create - App Supplied Address For Dump Only"
   :source_id: "cTBL6300.1"
   :description: "The cFE shall allow an Application to specify an address as the one and only buffer for a dump-only Table."
   :rationale: "Heritage code allowed for dump only tables to come from an address instead of a true table.  In this case, table services does not allocate any memory for the dump only table.  This is referred to an Application-Defined-Address-Table."

.. row:: CSV row 522
   :id: ROW_522
   :summary: "TBL: Initialize Contents"
   :source_id: "cTBL6302"
   :description: "Upon receipt of Request, the cFE shall initialize the contents of the Request specified Table Image with the contents of the Request specified File."
   :rationale: "Supports the cFE's dynamic Application model."

.. row:: CSV row 523
   :id: ROW_523
   :summary: "TBL: Initialize Contents - Greater Than Max Size"
   :source_id: "cTBL6302.1"
   :description: "If the Request specified File contains more data than the size of the Request specified Table, the Table Image will not be initialized and an Event Message shall be generated."
   :rationale: "If a File contains more data than memory allows, there is a high likelihood that the Application is expecting the data to be in a different format.  Additionally, the cFE would not know whether to throw out the last part or the first part of the data."

.. row:: CSV row 524
   :id: ROW_524
   :summary: "TBL: Initialize Contents - Partial"
   :source_id: "cTBL6302.2"
   :description: "If the Request specified File contains less data than the size of the Request specified Table, the first portion of the Table Image will be initialized with the contents of the File and an Event Message shall be generated."
   :rationale: "Some tables may allocate more space than is necessary at all times. The Event Message will serve as a warning but not prevent the initialization of the Table."

.. row:: CSV row 525
   :id: ROW_525
   :summary: "TBL: Provide ID"
   :source_id: "cTBL6303"
   :description: "Upon receipt of Request, the cFE shall provide the calling Application with a unique identifier of an existing Table Image."
   :rationale: "Some Applications will not want to create a Table but obtain a handle to one that is created by another Application."

.. row:: CSV row 526
   :id: ROW_526
   :summary: "TBL: Free Table Resources"
   :source_id: "cTBL6304"
   :description: "Upon receipt of Request, the cFE shall free resources allocated for the Request specified Table."
   :rationale: "Supports the cFE's dynamic Application model."

.. row:: CSV row 527
   :id: ROW_527
   :summary: "TBL: Provide Data Address"
   :source_id: "cTBL6305"
   :description: "Upon receipt of Request, the cFE shall provide the calling Application with the address of the Request specified Table data."
   :rationale: "The Table Service 'owns' all Tables and Applications must ask for the current address of the data because the Table Service may move the Table as updates are made."

.. row:: CSV row 528
   :id: ROW_528
   :summary: "TBL: Provide Data Address - Lock Contents"
   :source_id: "cTBL6305.1"
   :description: "Upon providing a calling Application with the address of a Table's data, the cFE shall lock the contents of the Table to prevent modification."
   :rationale: "The Table Service must wait for an Application to be done with the contents of the Table before considering modifying its contents.  This ensures data integrity while the Application accesses the Table contents. More than one Application can access a Table.  Therefore, a reference count will be necessary to ensure that all access is complete before a Table can be modified."

.. row:: CSV row 529
   :id: ROW_529
   :summary: "TBL: Provide Data Address - Modified Notification"
   :source_id: "cTBL6305.2"
   :description: "If a Table has been modified since the last Table address request, the cFE shall notify the calling Application that the Table has been modified."
   :rationale: "An Application may need to know when the contents of a Table have been updated."

.. row:: CSV row 530
   :id: ROW_530
   :summary: "TBL: Unlock"
   :source_id: "cTBL6306"
   :description: "Upon receipt of Request, the cFE shall unlock the contents of the Request specified Table."
   :rationale: "The Table Service must wait for an Application to be done with the contents of the Table before considering modifying its contents.  This ensures data integrity while the Application accesses the Table contents. More than one Application can access a Table.  Therefore, a reference count will be necessary to ensure that all access is complete before a Table can be modified."

.. row:: CSV row 531
   :id: ROW_531
   :summary: "TBL: Update With Pending Load"
   :source_id: "cTBL6308"
   :description: "Upon receipt of Request, the cFE shall update the request specified Table if a load is pending and it is unlocked."
   :rationale: "This gives control to the Application as to when the table update occurs."

.. row:: CSV row 532
   :id: ROW_532
   :summary: "TBL: Update With Pending Load - Locked"
   :source_id: "cTBL6308.1"
   :description: "If a Table is locked when an update Request is made, an appropriate error code shall be returned to the calling Application and the update shall not occur."
   :rationale: "The Application should be made aware that the table is not being updated because it is locked."

.. row:: CSV row 533
   :id: ROW_533
   :summary: "TBL: Provide Table Info"
   :source_id: "cTBL6309"
   :description: "Upon receipt of Request, the cFE shall provide the following information to the calling Application for the specified Table:\n\n- Size of the table\n- Number of Users the access to the table (sharing)\n- Filename of the last file used to modify the table\n- File creation time of last file used to modify the table\n- Time of last modification\n- Flag indicating if the Table has been initialized\n- Flag indicating if the Table is dump only\n- Flag indicating if the Table has a dedicated buffer\n- Flag indicating if the table is maintained in the Critical Data Store"
   :rationale: "Applications such as Checksum need to obtain info such as size of the table.    The API is a more generic solution."

.. row:: CSV row 534
   :id: ROW_534
   :summary: "TBL: Pending Action Status"
   :source_id: "cTBL6310"
   :description: "Upon receipt of Request the cFE shall indicate if the specified table has a validation, update, or dump pending."
   :rationale: "Applications must periodically check to see if they need to perform updates, validations or dumps."

.. row:: CSV row 535
   :id: ROW_535
   :summary: "TBL: Provide Data Addresses"
   :source_id: "cTBL6311"
   :description: "Upon receipt of Request, the cFE shall provide the calling Application with the addresses of the data for the tables requested if more than one table is needed."
   :rationale: "Applications may need to work with more than one table at a time."

.. row:: CSV row 536
   :id: ROW_536
   :summary: "TBL: Provide Data Addresses - Lock Contents"
   :source_id: "cTBL6311.1"
   :description: "Upon providing a calling Application with the addresses of a Tables' data, the cFE shall lock the contents of the Tables to prevent modification."
   :rationale: "The Table Service must wait for an Application to be done with the contents of the Table before considering modifying its contents.  This ensures data integrity while the Application accesses the Table contents."

.. row:: CSV row 537
   :id: ROW_537
   :summary: "TBL: Provide Data Addresses - Modified Notification"
   :source_id: "cTBL6311.2"
   :description: "If at least one Table has been modified since the last Table addresses request, the cFE shall notify the calling Application that a Table has been modified."
   :rationale: "An Application may need to know when the contents of a Tables has been updated; the Application just won't know which one."

.. row:: CSV row 538
   :id: ROW_538
   :summary: "TBL: Validate"
   :source_id: "cTBL6313"
   :description: "Upon receipt of a Request the cFE shall determine the validity of the contents of either the Active or Inactive Table Image of the requested Table if a validation request is pending."
   :rationale: "Performs table validation if a validation request is pending. This check is nominally performed during table management when validation has been requested but can performed independent of table management."

.. row:: CSV row 539
   :id: ROW_539
   :summary: "TBL: Dump To Buffer"
   :source_id: "cTBL6314"
   :description: "Upon receipt of a Request the cFE shall dump the requested Table to a buffer if a dump request is pending."
   :rationale: "Performs table dump to a buffer if a dump request is pending. This check is nominally performed during table management when a dump has been requested but can performed independent of table management."

.. row:: CSV row 540
   :id: ROW_540
   :summary: "TBL: Modified"
   :source_id: "cTBL6315"
   :description: "Upon receipt of a Request, the cFE shall perform the following actions on a Table:\n\n- Update critical table data in CDS\n- Update the time of last modification\n- Update the CRC\n- Update the last loaded filename with modified indicator\n- Flag the update notification for other applications"
   :rationale: "Capability to request cFE to perform maintenance on a table that has been modified by an application."

.. row:: CSV row 541
   :id: ROW_541
   :summary: "TBL: Manage"
   :source_id: "cTBL6316"
   :description: "Upon receipt of a Request, the cFE shall perform the following actions on a table:\n\n- Validate Table if request pending\n- Dump Table if request pending\n- Update Table if request pending"
   :rationale: "Capability to process standard pending requests on a table."

.. row:: CSV row 542
   :id: ROW_542
   :summary: "TBL: Free Resources On Power On Reset"
   :source_id: "cTBL6500"
   :description: "Upon a Power-on Reset all Table resources shall be freed."
   :rationale: "The Table Service cannot assume the contents of any Table is legitimate after a reset."

.. row:: CSV row 543
   :id: ROW_543
   :summary: "TBL: Free Resources On Processor Reset"
   :source_id: "cTBL6501"
   :description: "Upon a Processor Reset all Table resources shall be freed."
   :rationale: "The Table Service cannot assume the contents of any Table is legitimate after a reset."

.. row:: CSV row 544
   :id: ROW_544
   :summary: "TBL: Free Resources On Processor Reset - Preserve Critical"
   :source_id: "cTBL6501.1"
   :description: "If the Table is a critical table then the contents of the Table shall be preserved."
   :rationale: "Goal of a processor reset is to preserve certain data to facilitate recovery."

.. row:: CSV row 545
   :id: ROW_545
   :summary: "TIME: Housekeeping Message"
   :source_id: "cTIME2000"
   :description: "Upon receipt of a Message, the cFE shall generate a housekeeping message that includes the following Time Services items:\n\n- Time Status\n- MET\n- STCF\n- Leap Seconds\n- STCF continuous adjustment value."
   :rationale: "Generate housekeeping message for system awareness and management."

.. row:: CSV row 546
   :id: ROW_546
   :summary: "TIME: NOOP Event"
   :source_id: "cTIME2001"
   :description: "Upon receipt of Command the cFE shall generate a NO-OP event message."
   :rationale: "This command is useful as a general sub-system aliveness test."

.. row:: CSV row 547
   :id: ROW_547
   :summary: "TIME: Zero Counters"
   :source_id: "cTIME2002"
   :description: "Upon receipt of Command the cFE shall set to zero all counters reported in Time Services telemetry."
   :rationale: "This command is a common feature in heritage sub-system software design."

.. row:: CSV row 548
   :id: ROW_548
   :summary: "TIME: Valid Command Counter"
   :source_id: "cTIME2003"
   :description: "Upon receipt of valid command, the cFE shall increment the valid command counter."
   :rationale: "The ground needs the capability to verify that the command was received and accepted by the cFE.  Details of valid commands are documented in the cFE User's Guide."

.. row:: CSV row 549
   :id: ROW_549
   :summary: "TIME: Invalid Command Counter"
   :source_id: "cTIME2004"
   :description: "Upon receipt of an invalid command, the cFE shall in increment the invalid command counter."
   :rationale: "The ground needs an indicator if a command is rejected by the cFE. Details of what makes a command invalid are documented in the cFE User's Guide."

.. row:: CSV row 550
   :id: ROW_550
   :summary: "TIME: Set Leap Seconds"
   :source_id: "cTIME2005"
   :description: "Upon receipt of Command the cFE shall set the number of Leap Seconds to the Command-specified value."
   :rationale: "The decision to introduce a leap second in UTC is the responsibility of the International Earth Rotation Service (IERS).  The count of Leap Seconds has been incremented about every 500 days since 1972.  It is therefore likely that a mission will need to update."

.. row:: CSV row 551
   :id: ROW_551
   :summary: "TIME: Set STCF"
   :source_id: "cTIME2006"
   :description: "Upon receipt of Command the cFE shall set the STCF to the Command specified value."
   :rationale: "The cFE must be provided with the appropriate correlation factor, that when combined with the current MET and Leap Seconds values, will result in current time. Historically this command has been referred to as 'jam loading' time."

.. row:: CSV row 552
   :id: ROW_552
   :summary: "TIME: Update STCF Given Current Time"
   :source_id: "cTIME2007"
   :description: "Upon receipt of Command the cFE shall compute a new value for STCF using the Command-specified value as current time."
   :rationale: "This command provides a useful alternative to setting the STCF explicitly, as the command does not require knowledge of the current MET value. If the default time format is TAI, the new value for STCF is the Command-specified time value less MET."

.. row:: CSV row 553
   :id: ROW_553
   :summary: "TIME: Delta Adjust STCF"
   :source_id: "cTIME2009"
   :description: "Upon receipt of Command the cFE shall make a continuous 1Hz delta adjustment to the STCF by the Command-specified value."
   :rationale: "Upon receipt of a Command to make a 'continuous' adjustment to the STCF, the cFE shall adjust the STCF each second by the Command-specified value. The commanded value is signed so a positive or negative adjustment may be made."

.. row:: CSV row 554
   :id: ROW_554
   :summary: "TIME: Switch Tone Signal Source"
   :source_id: "cTIME2010"
   :description: "Upon receipt of Command the cFE shall switch to the Command-specified Tone Signal source."
   :rationale: "The behavior of this command is hardware specific but provides the capability to command Tone Signal source selection if implemented at the hardware level."

.. row:: CSV row 555
   :id: ROW_555
   :summary: "TIME: Diagnostic Message"
   :source_id: "cTIME2011"
   :description: "Upon receipt of Command the cFE shall generate a Software Bus message that includes time diagnostic information."
   :rationale: "When testing or debugging the time application, more details about time services are required."

.. row:: CSV row 556
   :id: ROW_556
   :summary: "TIME: External Time Update Mode"
   :source_id: "cTIME2012"
   :description: "Upon receipt of Command the cFE Time Services shall set the External Time Update Mode to the specified value, either use or ignore Tone Signal and Data when updating time."
   :rationale: "Historically referred to as forced flywheeling.  This provides an easy way to test local time calculations and compare against external time or force internal timekeeping operationally."

.. row:: CSV row 557
   :id: ROW_557
   :summary: "TIME: External Time Update Mode - Ignore Updates"
   :source_id: "cTIME2012.1"
   :description: "The cFE shall propagate time internally when set to ignore external time updates."
   :rationale: "Ignore external time updates and update time internally when configured to do so.  Will still accept Tone Signal and Data but won't update timekeeping based on the externally provided timing information."

.. row:: CSV row 558
   :id: ROW_558
   :summary: "TIME: External Time Update Mode - Use Updates"
   :source_id: "cTIME2012.2"
   :description: "The cFE shall update timekeeping when a Tone Signal and Data pair have been received when set to use external time updates."
   :rationale: "Use external time updates to update timekeeping values when configured to do so.  Timekeeping in this context is intentionally vague since it depends on system mode, configuration and hardware implementation.  This requirement just covers using the external data, not how exactly it is used."

.. row:: CSV row 559
   :id: ROW_559
   :summary: "TIME: Add To SCTF"
   :source_id: "cTIME2013"
   :description: "Upon receipt of Command the cFE shall add the Command specified value to SCTF."
   :rationale: "One-time (aka jump) value added to SCTF supports time adjustment for time servers or time clients that are set to ignore external Tone updates."

.. row:: CSV row 560
   :id: ROW_560
   :summary: "TIME: Subtract From SCTF"
   :source_id: "cTIME2014"
   :description: "Upon receipt of Command the cFE shall subtract the Command specified value from SCTF."
   :rationale: "One-time (aka jump) value subtracted from SCTF supports time adjustment for time servers or time clients that are set to ignore external Tone updates."

.. row:: CSV row 561
   :id: ROW_561
   :summary: "TIME: Tone Data Send"
   :source_id: "cTIME2015"
   :description: "Upon receipt of a Message, the cFE shall generate a message that contains Tone Data."
   :rationale: "Enables scheduler or another app to schedule time at tone data messages."

.. row:: CSV row 562
   :id: ROW_562
   :summary: "TIME: Tone Data Update"
   :source_id: "cTIME2016"
   :description: "Upon receipt of a Message, the cFE shall update timekeeping if a paired Tone Signal has been received."
   :rationale: "Once a Tone Data and Signal pair are received, timekeeping will be updated if External Data Use is enabled.  Paired statement allows for time is or time was configuration (Data before or after Signal)."

.. row:: CSV row 563
   :id: ROW_563
   :summary: "TIME: Tone Signal Update"
   :source_id: "cTIME2017"
   :description: "Upon receipt of a Message, the cFE shall update timekeeping if paired Tone Data has been received."
   :rationale: "Once a Tone Data and Signal pair are received, timekeeping will be updated if External Data Use is enabled.  Paired statement allows for time is or time was configuration (Data before or after Signal)."

.. row:: CSV row 564
   :id: ROW_564
   :summary: "TIME: Trigger 1Hz Cycle Processing"
   :source_id: "cTIME2018"
   :description: "Upon receipt of a Message, the cFE shall trigger the 1 Hz processing cycle."
   :rationale: "Allows message triggered 1 Hz processing to support synchronization.  Processing depends on configuration such as registered synchronization callbacks, virtualized MET, etc so it's left as generic language in this requirement."

.. row:: CSV row 565
   :id: ROW_565
   :summary: "TIME: Set MET"
   :source_id: "cTIME2019"
   :description: "Upon receipt of a Command, the cFE shall update MET with the provided value."
   :rationale: "Hardware and configuration dependent command allows the capability to set MET if it is supported.  If not utilizing a virtual MET, the hardware will reject the command if not supported."

.. row:: CSV row 566
   :id: ROW_566
   :summary: "TIME: Add to Source Time"
   :source_id: "cTIME2020"
   :description: "Upon receipt of a Command, the cFE shall adjust timekeeping by adding the provided delta time."
   :rationale: "Capability to adjust timekeeping independent of Tone and SCTF.  Used to tune a system given Tone, 1Hz, or MET external dependencies.  Timekeeping here remains abstract since it's dependent on configuration and mode governed by other requirements.  Delta time persists until removed (independent of other external updates)."

.. row:: CSV row 567
   :id: ROW_567
   :summary: "TIME: Subtract From Source Time"
   :source_id: "cTIME2021"
   :description: "Upon receipt of a Command, the cFE shall adjust timekeeping by subtracting the provided delta time."
   :rationale: "Capability to adjust timekeeping independent of Tone and SCTF. Used to tune a system given Tone, 1Hz, or MET external dependencies. Timekeeping here remains abstract since it's dependent on configuration and mode governed by other requirements. Delta time persists until removed (independent of other external updates)."

.. row:: CSV row 568
   :id: ROW_568
   :summary: "TIME: Provide TAI"
   :source_id: "cTIME2300"
   :description: "Upon receipt of a Request, the cFE shall provide the TAI."
   :rationale: "Need to make the TAI available to applications."

.. row:: CSV row 569
   :id: ROW_569
   :summary: "TIME: Provide UTC"
   :source_id: "cTIME2301"
   :description: "Upon receipt of a Request, the cFE shall provide the UTC."
   :rationale: "Need to make the UTC available to applications."

.. row:: CSV row 570
   :id: ROW_570
   :summary: "TIME: Provide Time in Default Format"
   :source_id: "cTIME2302"
   :description: "Upon receipt of a Request, the cFE shall provide the current time computed in the default selection of UTC or TAI."
   :rationale: "One of the mission defined selections is the choice of whether TAI or UTC will be the default time format.  And most callers do not care which time format is the current default.  This function avoids having to modify each individual caller when the default is requested."

.. row:: CSV row 571
   :id: ROW_571
   :summary: "TIME: Provide MET"
   :source_id: "cTIME2303"
   :description: "Upon receipt of a Request, the cFE shall provide the MET."
   :rationale: "Need to make the MET available to applications."

.. row:: CSV row 572
   :id: ROW_572
   :summary: "TIME: Provide MET Seconds"
   :source_id: "cTIME2304"
   :description: "Upon receipt of a Request, the cFE shall provide the MET seconds."
   :rationale: "Need to make the MET seconds available to applications.  This capability simplifies application logic."

.. row:: CSV row 573
   :id: ROW_573
   :summary: "TIME: Provide MET Sub-Seconds"
   :source_id: "cTIME2305"
   :description: "Upon receipt of a Request, the cFE shall provide the MET sub-seconds."
   :rationale: "Need to make the MET sub-seconds available to applications.  This capability simplifies application logic."

.. row:: CSV row 574
   :id: ROW_574
   :summary: "TIME: Provide STCF"
   :source_id: "cTIME2306"
   :description: "Upon receipt of a Request, the cFE shall provide the STCF."
   :rationale: "Need to make the STCF available to applications."

.. row:: CSV row 575
   :id: ROW_575
   :summary: "TIME: Provide Leap Seconds"
   :source_id: "cTIME2307"
   :description: "Upon receipt of a Request, the cFE shall provide the Leap Seconds."
   :rationale: "Need to make the Leap Seconds available to applications."

.. row:: CSV row 576
   :id: ROW_576
   :summary: "TIME: Provide Clock State"
   :source_id: "cTIME2308"
   :description: "Upon receipt of a Request, the cFE shall provide the Clock State."
   :rationale: "Need to make the Clock State available to applications.  Due to lack of a demonstrable use case, the requirement to provide clock state data as part of 'get time' functions has been deleted."

.. row:: CSV row 577
   :id: ROW_577
   :summary: "TIME: Add Values"
   :source_id: "cTIME2309"
   :description: "Upon receipt of a Request, the cFE shall provide the result of adding the two requested time values."
   :rationale: "Need to provide a common time addition function available to applications."

.. row:: CSV row 578
   :id: ROW_578
   :summary: "TIME: Subtract Values"
   :source_id: "cTIME2310"
   :description: "Upon receipt of a Request, the cFE shall provide the result of subtracting the two requested time values."
   :rationale: "Need to provide a common time subtraction function available to applications."

.. row:: CSV row 579
   :id: ROW_579
   :summary: "TIME: Compare Values"
   :source_id: "cTIME2311"
   :description: "Upon receipt of a Request, the cFE shall provide the result of comparing the two requested time values."
   :rationale: "Need to provide a common time comparison function available to applications."

.. row:: CSV row 580
   :id: ROW_580
   :summary: "TIME: Convert Sub-Seconds To Micro-Seconds"
   :source_id: "cTIME2312"
   :description: "Upon receipt of a Request, the cFE shall provide the micro-second conversion of the requested sub-seconds value."
   :rationale: "Converting elapsed time from sub-seconds to micro-seconds is a commonly used conversion utility."

.. row:: CSV row 581
   :id: ROW_581
   :summary: "TIME: Convert Micro-Seconds To Sub-Seconds"
   :source_id: "cTIME2313"
   :description: "Upon receipt of a Request, the cFE shall provide the sub-second conversion of the requested micro-second value."
   :rationale: "Abstract conversion support."

.. row:: CSV row 582
   :id: ROW_582
   :summary: "TIME: Provide Readable Format"
   :source_id: "cTIME2314"
   :description: "Upon receipt of a Request, the cFE shall provide the requested time value in the following format: `yyyy-ddd-hh:mm:ss.xxxxx\\0`"
   :rationale: "Converts the requested time value into a readable string format."

.. row:: CSV row 583
   :id: ROW_583
   :summary: "TIME: Tone Data Given MET"
   :source_id: "cTIME2315"
   :description: "Upon receipt of a Request, the cFE shall update timekeeping based on the requested MET and provide a corresponding Tone Data message."
   :rationale: "Trigger to create Tone Data message given external MET."

.. row:: CSV row 584
   :id: ROW_584
   :summary: "TIME: Tone Data Given Time and Leap Seconds"
   :source_id: "cTIME2316"
   :description: "Upon receipt of a Request, the cFE shall update timekeeping based on the requested time and leap seconds and provide a corresponding Tone Data message."
   :rationale: "Trigger to create Tone Data message given external time and leap seconds, typical of a GPS based timing system."

.. row:: CSV row 585
   :id: ROW_585
   :summary: "TIME: Tone Data Given Time"
   :source_id: "cTIME2317"
   :description: "Upon receipt of a Request, the cFE shall update timekeeping based on the requested Time and provide a corresponding Tone Data message."
   :rationale: "Trigger to create Tone Data message given external time."

.. row:: CSV row 586
   :id: ROW_586
   :summary: "TIME: Register Synchronization Callback"
   :source_id: "cTIME2318"
   :description: "Upon receipt of a Request, the cFE shall register the requested function for callback upon receipt of Tone Signal."
   :rationale: "Manage synchronization of calls at receipt of Tone Signal."

.. row:: CSV row 587
   :id: ROW_587
   :summary: "TIME: Unregister Synchronization Callback"
   :source_id: "cTIME2319"
   :description: "Upon receipt of a Request, the cFE shall unregister the requested function for callback upon receipt of Tone Signal."
   :rationale: "Manage synchronization of calls at receipt of Tone Signal."

.. row:: CSV row 588
   :id: ROW_588
   :summary: "TIME: Get Clock State Flags"
   :source_id: "cTIME2320"
   :description: "Upon receipt of a Request, the cFE shall provide the clock state flags."
   :rationale: "Provides clock state converted to flag values."

.. row:: CSV row 589
   :id: ROW_589
   :summary: "TIME: Convert MET to Spacecraft Time"
   :source_id: "cTIME2321"
   :description: "Upon receipt of a Request, the cFE shall convert the provided MET to spacecraft time."
   :rationale: "Converts the provided MET to spacecraft time based on current configuration of the system."

.. row:: CSV row 590
   :id: ROW_590
   :summary: "TIME: Trigger 1Hz Cycle Processing"
   :source_id: "cTIME2322"
   :description: "Upon receipt of a Request, the cFE shall trigger the 1 Hz processing cycle."
   :rationale: "Allows API triggered 1 Hz processing to support synchronization. Processing depends on configuration such as registered synchronization callbacks, virtualized MET, etc so it's left as generic language in this requirement."

.. row:: CSV row 591
   :id: ROW_591
   :summary: "TIME: Trigger Tone Signal Processing"
   :source_id: "cTIME2323"
   :description: "Upon receipt of a Request, the cFE shall trigger the Tone Signal processing cycle."
   :rationale: "Allows API triggered Tone Signal processing to support synchronization. Processing depends on configuration such as registered synchronization callbacks, virtualized MET, etc so it's left as generic language in this requirement."

.. row:: CSV row 592
   :id: ROW_592
   :summary: "TIME: Power On Reset Default Values"
   :source_id: "cTIME2500"
   :description: "Upon a Power-on Reset the cFE shall set the following time elements to their `<MISSION_DEFINED>` default values:\n\n- Time Status Data\n- STCF\n- Leap Seconds"
   :rationale: "At power on, the presumption is that the MET h/w register has been reset.  It is common to set the STCF and Leap Seconds at startup such that time is computed to a known and recognizable value."

.. row:: CSV row 593
   :id: ROW_593
   :summary: "TIME: Processor Reset CDS Values"
   :source_id: "cTIME2501"
   :description: "Upon a Processor Reset the cFE shall acquire the following time elements from the `<MISSION_DEFINED>` Critical Data Store:\n\n- Time Status Data\n- STCF\n- Leap Seconds"
   :rationale: "Time is a critical system resource and every effort should be made to preserve it.  Following a processor reset, the presumption is that the MET h/w register is unaffected and that previously 'good' values for STCF and Leap Seconds can still be used to correct."

.. row:: CSV row 594
   :id: ROW_594
   :summary: "TIME: Processor Reset Verify CDS"
   :source_id: "cTIME2502"
   :description: "Upon a Processor Reset the cFE shall verify the Critical Data Store used to store time values."
   :rationale: "Verification of potentially damaged stored data is a standard practice.  Note that because time can be any value, verification potentially involves using a pattern."

.. row:: CSV row 595
   :id: ROW_595
   :summary: "TIME: Processor Reset Verify CDS - Initialize On Failure"
   :source_id: "cTIME2502.1"
   :description: "If the critical data store is not valid, all of the time elements shall be initialized in the same fashion as following a power-on reset."
   :rationale: "If the CDS can't be trusted, initialize to default values."

.. row:: CSV row 596
   :id: ROW_596
   :summary: "TIME: CDS Elements"
   :source_id: "cTIME2700"
   :description: "During normal operation, the cFE shall preserve the following time elements in the `<MISSION_DEFINED>` Critical Data Store:\n\n- Time Status Data\n- STCF\n- Leap Seconds\n- MET"
   :rationale: "Time is a critical system resource and every effort should be made to preserve it.  Preserving time allows applications to 'fly through' resets."
